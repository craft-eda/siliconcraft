//! The memory `flatten` holds while it plans: the flat names are not kept in sets.
//!
//! Own process: global allocation accounting.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "a test fixture"
)]
use craft_alloc_probe::Live;
use craft_db::{Db, MasterRef, PortDir, flatten, set_block};

#[global_allocator]
static ALLOC: Live = Live::new();

/// The cells of one `leaf`; each brings a cell and an internal net with a flat name.
const CHAIN: usize = 50;

/// `n` instances of `leaf(a, y)`.
fn design(n: usize, pad: usize) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    // The cell: a module that stays whole in the flat design.
    let gcell = t.add_module("gcell");
    for (name, dir) in [("A", PortDir::Input), ("Z", PortDir::Output)] {
        let net = t.add_net(craft_db::ROOT_SCOPE, name, gcell).unwrap();
        let p = t.add_port(gcell, name, None, dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
    }
    set_block(&mut t, "gcell").unwrap();
    let leaf = t.add_module("leaf");
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", leaf).unwrap();
    let y = t.add_net(craft_db::ROOT_SCOPE, "y", leaf).unwrap();
    for (name, net, dir) in [("a", a, PortDir::Input), ("y", y, PortDir::Output)] {
        let p = t.add_port(leaf, name, None, dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
    }
    // A chain of cells joined by internal nets.
    let mut from = a;
    for k in 0..CHAIN {
        let to = if k + 1 == CHAIN {
            y
        } else {
            t.add_net(craft_db::ROOT_SCOPE, &format!("w{k}"), leaf)
                .unwrap()
        };
        let g = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("g{k}"),
                leaf,
                MasterRef::Module(gcell),
            )
            .unwrap();
        for (pn, net) in [("A", from), ("Z", to)] {
            let pin = t.add_pin(g, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        from = to;
    }
    let top = t.add_module("top");
    for k in 0..n {
        let u = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("unit_{}{k:06}", "u".repeat(pad)),
                top,
                MasterRef::Module(leaf),
            )
            .unwrap();
        for pn in ["a", "y"] {
            let net = t
                .add_net(craft_db::ROOT_SCOPE, &format!("{pn}_{k:06}"), top)
                .unwrap();
            let pin = t.add_pin(u, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
    }
    t.set_top(Some(top)).unwrap();
    let _ = t.commit("build");
    db
}

/// The bytes alive at the peak of `flatten` that are not alive after it, for `n` instances
/// whose names are `pad` characters longer.
fn transient(n: usize, pad: usize) -> isize {
    let mut db = design(n, pad);
    ALLOC.start();
    let base = ALLOC.live();
    ALLOC.reset_peak();
    let mut t = db.begin();
    flatten(&mut t).unwrap();
    let during = ALLOC.peak() - base;
    let _ = t.commit("flatten");
    let kept = ALLOC.live() - base;
    ALLOC.stop();
    during - kept
}

#[test]
fn flatten_does_not_hold_a_copy_of_every_flat_name() {
    let n = 400;
    let short = transient(n, 0);
    let long = transient(n, 200);
    // A cell and a net per chain step (less one) take the long name of the instance. The memory held
    // while flatten runs and freed after it does not grow with the length of the names beyond
    // a few bytes per object: the plan keeps no copy of a name.
    let per_object = (long - short) / (2 * CHAIN * n).cast_signed();
    println!("flatten: transient {short} and {long} bytes, {per_object} bytes more per object");
    assert!(
        per_object < 50,
        "{per_object} bytes per flat object for 200 more characters"
    );
}
