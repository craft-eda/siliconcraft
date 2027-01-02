//! Macro arrays: the orientation relative to the block, the own block of a macro, the fill
//! order by name, the macros fixed at their places, and the count of the rules.

use craft_core::geom::Orient;
use sc_bundle::{Cluster, Floorplan};

use crate::fixture::{design, design_full, design_with, diags, file, has, nodes};
use crate::resolve::{array, base_block, block, col};

/// An island of one row of two macros, 100 apart, without an orientation.
const ROW: &str = "at_um = [0, 0]\nrows = 1\ncols = 2\npitch_um = [100, 60]\nmirror = \"none\"";

/// A macro keeps its orientation relative to its block: in a block that is in FN in the base
/// part and in the file, a macro in FN stays in FN, and resolving the result again changes
/// nothing.
#[test]
fn a_macro_keeps_its_orientation_relative_to_its_block() {
    let mut n = nodes();
    n[2].7 = 1;
    n[3].7 = 1;
    let d = design_with(
        &n,
        vec![base_block("top/a", vec![[0, 0, 400, 400]], Orient::FN)],
        |_| {},
    );
    let body = format!(
        "{}{}",
        block("top/a", "hard", [0, 0], [400, 400], "orient = \"FN\""),
        array("", ROW)
    );
    let r = crate::fixture::resolve(&d, &body).unwrap();
    assert_eq!(col(&r, |c| &c.orient)[2..4], [1, 1]);
    assert_eq!(col(&r, |c| &c.x)[2..4], [300, 200]);
    let out = d.dir.path().join("once");
    r.write(&out, d.net.manifest_hash()).unwrap();
    let again = sc_blocks::resolve(&file(&body), &d.net, &Floorplan::open(&out).unwrap()).unwrap();
    for (a, b) in [
        (col(&r, |c| &c.x), col(&again, |c| &c.x)),
        (col(&r, |c| &c.y), col(&again, |c| &c.y)),
    ] {
        assert_eq!(a, b);
    }
    assert_eq!(col(&r, |c| &c.orient), col(&again, |c| &c.orient));
    // The block turns back to N: the macros, N relative to it, are in N.
    let back = format!(
        "{}{}",
        block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\""),
        array("", ROW)
    );
    let r = crate::fixture::resolve(&d, &back).unwrap();
    assert_eq!(col(&r, |c| &c.orient)[2..4], [0, 0]);
}

/// A place must lie in the macro's own block, not only in the array's.
#[test]
fn a_place_outside_the_own_block_of_a_macro() {
    let cl: Vec<Cluster> = ["top/a", "top/a/b", "top/a/b/x"]
        .iter()
        .enumerate()
        .map(|(i, p)| Cluster {
            name: format!("c{i}"),
            path: (*p).to_owned(),
        })
        .collect();
    let n = vec![(10, 10, 1, 2, 0, 0, 1, 0), (10, 10, 0, 0, 600, 600, 0, 0)];
    let d = design_full(&n, Vec::new(), None, &cl, (1, 2), |_| {});
    let body = format!(
        "{}{}[[macro_array]]\nblock = \"top/a\"\npath = \"top/a\"\nanchor = \"block\"\n[[macro_array.island]]\ncorner = \"sw\"\nat_um = [500, 500]\nrows = 1\ncols = 1\npitch_um = [10, 10]\nmirror = \"none\"\norient = \"N\"\n",
        block("top/a", "hard", [0, 0], [1000, 1000], "orient = \"N\""),
        block("top/a/b", "hard", [0, 0], [100, 100], "orient = \"N\"")
    );
    let r = crate::fixture::resolve(&d, &body);
    has(
        &diags(&r),
        "BLK0048",
        &[
            "island 0 place 0 (row 0, column 0) is outside the shape of block top/a/b, the block of node 0",
        ],
    );
}

/// The macros fill the places in the order of their names when the part has names, and the
/// note names the first and last of each island.
#[test]
fn macros_fill_the_places_by_name() {
    let names = ["c0", "c1", "m_b", "m_a", "c4", "p5", "c6"];
    let d = design_full(
        &nodes(),
        Vec::new(),
        Some(&names),
        &crate::fixture::clusters(),
        (1, 2),
        |_| {},
    );
    let body = format!(
        "{}{}",
        block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\""),
        array("", &format!("{ROW}\norient = \"N\""))
    );
    let r = crate::fixture::resolve(&d, &body).unwrap();
    assert_eq!(col(&r, |c| &c.x)[2..4], [100, 0]);
    has(
        &diags(&Ok(r)),
        "BLK0065",
        &["laid out 2 macros, anchor block: island 0 m_a to m_b"],
    );
}

/// A macro that an array lays out is fixed there; a note counts those that were movable, and the
/// rules count only the macros outside the arrays.
#[test]
fn array_macros_are_fixed_and_not_counted_by_the_rules() {
    let mut n = nodes();
    n[2].6 = 0;
    n[3].6 = 0;
    let d = design_with(&n, Vec::new(), |_| {});
    let body = format!(
        "{}[[macro_rule]]\npath = \"top/a/m\"\nanchor = \"block\"\n{}",
        block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\""),
        array("", &format!("{ROW}\norient = \"N\""))
    );
    let r = crate::fixture::resolve(&d, &body).unwrap();
    assert_eq!(col(&r, |c| &c.fixed)[2..4], [1, 1]);
    let ds = diags(&Ok(r));
    has(
        &ds,
        "BLK0070",
        &["2 macros that were movable in the base part are fixed"],
    );
    has(
        &ds,
        "BLK0064",
        &["macro_rule[0] (path top/a/m, anchor block) decides 0 macros outside the macro arrays"],
    );
}

/// An island that alternates its mirroring from a stated orientation gives the same part when
/// its result is resolved again.
#[test]
fn an_alternating_island_resolves_to_itself() {
    let d = design();
    let body = format!(
        "{}{}",
        block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\""),
        array(
            "",
            "at_um = [0, 0]\nrows = 1\ncols = 2\npitch_um = [100, 60]\nmirror = \"cols\"\norient = \"N\""
        )
    );
    let r = crate::fixture::resolve(&d, &body).unwrap();
    assert_eq!(col(&r, |c| &c.orient)[2..4], [0, 1]);
    let out = d.dir.path().join("once");
    r.write(&out, d.net.manifest_hash()).unwrap();
    let again = sc_blocks::resolve(&file(&body), &d.net, &Floorplan::open(&out).unwrap()).unwrap();
    assert_eq!(col(&r, |c| &c.orient), col(&again, |c| &c.orient));
    assert_eq!(r.pin_fix, again.pin_fix);
}
