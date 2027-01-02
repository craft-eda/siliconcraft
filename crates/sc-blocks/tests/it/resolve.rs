//! Resolve: the columns of the new floorplan part, `BLK0041` to `BLK0052` and the notes and
//! warnings `BLK0063` to `BLK0072`, over the design of `fixture.rs`.

use craft_core::geom::Orient;
use sc_blocks::Resolved;
use sc_bundle::{Block, BlockKind, Floorplan, Routing};

use crate::fixture::{
    AB, Design, design, design_full, design_with, diags, has, lacks, nodes, resolve,
};

/// A column of a resolved part as one vector.
pub(crate) fn col<T: Copy>(r: &Resolved, f: impl Fn(&sc_blocks::NodeChunk) -> &Vec<T>) -> Vec<T> {
    r.nodes.iter().flat_map(|c| f(c).iter().copied()).collect()
}

pub(crate) fn block(path: &str, kind: &str, at: [i32; 2], size: [i32; 2], more: &str) -> String {
    format!(
        "[[block]]\npath = \"{path}\"\nkind = \"{kind}\"\nat_um = [{}, {}]\nsize_um = [{}, {}]\n{more}\n",
        at[0], at[1], size[0], size[1]
    )
}

pub(crate) fn base_block(path: &str, boxes: Vec<[i32; 4]>, orient: Orient) -> Block {
    Block {
        id: 0,
        path: path.to_owned(),
        parent: None,
        master: None,
        orient,
        boxes,
        kind: BlockKind::Hard,
        density_cap: None,
        routing: None,
    }
}

#[test]
fn nodes_take_the_box_set_of_their_innermost_block() {
    let d = design();
    let r = resolve(&d, AB).unwrap();
    // top/a and top/a/m are block 0, top/b block 1; the port and top/c are in no block.
    assert_eq!(col(&r, |c| &c.block), vec![0, 0, 0, 0, 1, -1, -1]);
    assert_eq!(col(&r, |c| &c.node_box), vec![1, 1, 1, 1, 2, 0, 0]);
    assert_eq!(
        col(&r, |c| &c.x),
        nodes().iter().map(|n| n.4).collect::<Vec<_>>()
    );
    assert_eq!(
        r.boxes,
        vec![0, 0, 1000, 1000, 0, 0, 400, 400, 500, 0, 900, 400]
    );
    assert_eq!(r.box_set_start, Vec::<u32>::new());
    // Node 3 is in FS: its pin at (1, 2) of a 100 x 50 macro is at (1, 48).
    assert_eq!(r.pin_fix, (vec![3], vec![1], vec![48]));
    assert_eq!(r.header.blocks[1].kind, BlockKind::Soft);
    let ds = diags(&Ok(r.clone()));
    has(
        &ds,
        "BLK0063",
        &[
            "utilisation of 2 block shapes",
            "top/a 0.0013",
            "top/b 0.000",
        ],
    );
    assert_eq!(r.utilisation[0].fixed_area, 10_000);
    assert_eq!(r.utilisation[0].movable_area, 200);
    // The part reads back.
    let out = d.dir.path().join("out");
    r.write(&out, d.net.manifest_hash()).unwrap();
    let f = Floorplan::open(&out).unwrap();
    f.check_netlist(&d.net).unwrap();
    assert_eq!(f.node_block(), &[0, 0, 0, 0, 1, -1, -1]);
    assert_eq!(f.pin_fix_index(), &[3]);
    assert_eq!(f.node_anchor(), &[] as &[u8]);
}

#[test]
fn a_rectilinear_block_is_a_box_set_and_masters_give_shape_and_routing() {
    let d = design();
    let r = resolve(
        &d,
        "[[master]]\nname = \"l\"\nboxes_um = [[0, 0, 400, 300], [0, 300, 200, 400]]\nrouting = { policy = \"over\", h = 1.5, v = 0.5 }\n\
         [[block]]\npath = \"top/a\"\nkind = \"hard\"\nat_um = [0, 0]\nmaster = \"l\"\norient = \"N\"\ndensity_cap = 0.5\n\
         [[blockage]]\nbox_um = [900, 900, 1000, 1000]\ndensity_cap = 0.0\n",
    )
    .unwrap();
    assert_eq!(r.box_set_start, vec![0, 1, 3]);
    assert_eq!(r.header.blocks[0].master.as_deref(), Some("l"));
    assert_eq!(
        r.header.blocks[0].routing,
        Some(Routing::Over { h: 1.5, v: 0.5 })
    );
    assert_eq!(r.blockage_cap, vec![0.5, 0.5, 0.0]);
    assert_eq!(r.blockage_box.len(), 12);
    let out = d.dir.path().join("out");
    r.write(&out, d.net.manifest_hash()).unwrap();
    assert_eq!(
        Floorplan::open(&out).unwrap().box_set(1),
        &[0, 0, 400, 300, 0, 300, 200, 400]
    );
}

#[test]
fn nodes_move_and_mirror_with_their_block() {
    let d = design_with(
        &nodes(),
        vec![base_block("top/a", vec![[0, 0, 400, 400]], Orient::N)],
        |_| {},
    );
    let r = resolve(
        &d,
        &block("top/a", "hard", [500, 500], [400, 400], "orient = \"FN\""),
    )
    .unwrap();
    let (x, y, o) = (col(&r, |c| &c.x), col(&r, |c| &c.y), col(&r, |c| &c.orient));
    // A movable cell moves, mirrored, and keeps its orientation.
    assert_eq!((x[0], y[0], o[0]), (840, 550, 0));
    // A fixed macro moves and takes the mirror: N becomes FN, FS becomes S.
    assert_eq!((x[2], y[2], o[2]), (700, 600, 1));
    assert_eq!((x[3], y[3], o[3]), (700, 700, 3));
    // The other nodes stay.
    assert_eq!((x[4], y[4]), (600, 50));
}

#[test]
fn a_base_block_of_another_size_does_not_carry() {
    let d = design_with(
        &nodes(),
        vec![
            base_block("top/a", vec![[0, 0, 300, 300]], Orient::N),
            base_block("top/z", vec![[600, 600, 700, 700]], Orient::N),
        ],
        |w| {
            w.column_all("blockage_box", &[0, 0, 10, 10]).unwrap();
            w.column_all("blockage_cap", &[0.0f32]).unwrap();
        },
    );
    let r = resolve(
        &d,
        &block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\""),
    )
    .unwrap();
    assert_eq!(col(&r, |c| &c.x)[0], 50);
    let ds = diags(&Ok(r));
    has(
        &ds,
        "BLK0067",
        &[
            "1 blocks of the base part do not carry their nodes",
            ": top/a (another size)",
        ],
    );
    has(
        &ds,
        "BLK0068",
        &["the 1 blockages of the base part are replaced"],
    );
    has(
        &ds,
        "BLK0069",
        &[
            "1 blocks of the base part are not in the file",
            "(first: top/z)",
        ],
    );
}

/// A base block in a turned orientation does not carry its nodes.
#[test]
fn a_turned_base_block_does_not_carry() {
    let d = design_with(
        &nodes(),
        vec![base_block("top/a", vec![[0, 0, 400, 400]], Orient::W)],
        |_| {},
    );
    let r = resolve(
        &d,
        &block("top/a", "hard", [0, 0], [400, 400], "orient = \"FN\""),
    )
    .unwrap();
    assert_eq!(col(&r, |c| &c.x)[0], 50);
    has(
        &diags(&Ok(r)),
        "BLK0067",
        &[
            "1 blocks of the base part do not carry their nodes",
            ": top/a (a turned orientation)",
        ],
    );
}

/// A turned fixed node moves with a mirrored block and takes the mirror in its orientation,
/// with the footprint of its orientation.
#[test]
fn a_turned_fixed_node_takes_the_mirror() {
    let mut n = nodes();
    n[2].7 = 4;
    let d = design_with(
        &n,
        vec![base_block("top/a", vec![[0, 0, 400, 400]], Orient::N)],
        |_| {},
    );
    let r = resolve(
        &d,
        &block("top/a", "hard", [0, 0], [400, 400], "orient = \"FN\""),
    )
    .unwrap();
    // The footprint in W is 50 x 100 at (100, 100); mirrored in the block it is at (250, 100),
    // and W after FN is FW (code 5).
    assert_eq!(col(&r, |c| &c.x)[2], 250);
    assert_eq!(col(&r, |c| &c.orient)[2], 5);
}

/// The footprint of a turned node is its height by its width: a 10 x 100 macro in W fits a
/// block 100 wide and 20 tall, and not one 20 wide and 100 tall.
#[test]
fn a_turned_node_has_a_turned_footprint() {
    let n = vec![(10, 100, 1, 0, 0, 0, 1, 4), (10, 10, 0, 0, 50, 0, 0, 0)];
    let d = design_with(&n, Vec::new(), |_| {});
    let wide = resolve(
        &d,
        &block("top/a", "hard", [0, 0], [100, 20], "orient = \"N\""),
    );
    assert!(wide.is_ok(), "{:?}", diags(&wide));
    let tall = resolve(
        &d,
        &block("top/a", "hard", [0, 0], [20, 100], "orient = \"N\""),
    );
    has(
        &diags(&tall),
        "BLK0041",
        &["fixed node 0 at [0, 0, 100, 10] is not inside its block top/a"],
    );
}

#[test]
fn a_node_that_leaves_the_range() {
    let mut n = nodes();
    n[0].4 = 2_147_483_000;
    let d = design_with(
        &n,
        vec![base_block("top/a", vec![[0, 0, 400, 400]], Orient::N)],
        |_| {},
    );
    let r = resolve(
        &d,
        &block("top/a", "hard", [500, 0], [400, 400], "orient = \"N\""),
    );
    has(
        &diags(&r),
        "BLK0044",
        &["node 0 leaves the 32-bit range when it moves with block top/a"],
    );
}

#[test]
fn a_fixed_node_outside_its_block() {
    let d = design();
    let r = resolve(
        &d,
        &block("top/a", "hard", [0, 0], [200, 160], "orient = \"N\""),
    );
    let ds = diags(&r);
    has(
        &ds,
        "BLK0041",
        &["fixed node 3 at [100, 200, 200, 250] is not inside its block top/a"],
    );
    lacks(
        &ds.iter()
            .filter(|x| x.message.contains("node 2 "))
            .cloned()
            .collect::<Vec<_>>(),
        "BLK0041",
    );
}

#[test]
fn macros_anchored_to_the_die() {
    let d = design_with(
        &nodes(),
        vec![base_block("top/a", vec![[0, 0, 400, 400]], Orient::N)],
        |_| {},
    );
    let rule = "[[macro_rule]]\npath = \"top/a/m\"\nanchor = \"die\"\n[[macro_rule]]\npath = \"\"\nanchor = \"block\"\n";
    // The block mirrors in place; the anchored macros keep position and orientation.
    let r = resolve(
        &d,
        &format!(
            "{}{rule}",
            block("top/a", "hard", [0, 0], [400, 400], "orient = \"FN\"")
        ),
    )
    .unwrap();
    assert_eq!(col(&r, |c| &c.x)[2..4], [100, 100]);
    assert_eq!(col(&r, |c| &c.orient)[2..4], [0, 2]);
    assert_eq!(col(&r, |c| &c.anchor), vec![0, 0, 1, 1, 0, 0, 0]);
    assert_eq!(col(&r, |c| &c.x)[0], 340);
    let ds = diags(&Ok(r.clone()));
    has(
        &ds,
        "BLK0064",
        &[
            "macro_rule[0] (path top/a/m, anchor die) decides 2 macros outside the macro arrays, 2 of them fixed",
        ],
    );
    has(
        &ds,
        "BLK0064",
        &["macro_rule[1] (path every macro, anchor block) decides 0 macros"],
    );
    let out = d.dir.path().join("out");
    r.write(&out, d.net.manifest_hash()).unwrap();
    assert_eq!(
        Floorplan::open(&out).unwrap().node_anchor(),
        &[0, 0, 1, 1, 0, 0, 0]
    );
    // Outside the shape: one error per block.
    let r = resolve(
        &d,
        &format!(
            "{}{rule}",
            block("top/a", "hard", [0, 0], [200, 160], "orient = \"N\"")
        ),
    );
    has(
        &diags(&r),
        "BLK0042",
        &["block top/a: 1 macros anchored to the die lie outside its shape (first: node 3)"],
    );
}

#[test]
fn a_movable_node_that_fits_no_rectangle() {
    let d = design();
    let r = resolve(
        &d,
        &format!(
            "{}{}",
            block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\""),
            block("top/b", "soft", [500, 0], [5, 5], "orient = \"N\"")
        ),
    );
    has(
        &diags(&r),
        "BLK0043",
        &[
            "block top/b: 1 movable nodes fit nowhere inside its shape (first: node 4, footprint [600, 50, 610, 60])",
        ],
    );
}

/// A node that is wider or taller than every rectangle fits none, even when the other side fits.
#[test]
fn a_node_too_tall_for_its_block() {
    let d = design();
    let r = resolve(
        &d,
        &format!(
            "{}{}",
            block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\""),
            block("top/b", "soft", [500, 0], [20, 5], "orient = \"N\"")
        ),
    );
    has(
        &diags(&r),
        "BLK0043",
        &["block top/b: 1 movable nodes fit nowhere inside its shape"],
    );
}

/// A port belongs to no block, whatever its cluster: a fixed port outside a block is no fault.
#[test]
fn ports_belong_to_no_block() {
    let mut n = nodes();
    n[5].3 = 0;
    let d = design_with(&n, Vec::new(), |_| {});
    let r = resolve(&d, AB).unwrap();
    assert_eq!(col(&r, |c| &c.block)[5], -1);
    assert_eq!(col(&r, |c| &c.node_box)[5], 0);
}

#[test]
fn utilisation_limits() {
    let d = design();
    let r = resolve(
        &d,
        &format!(
            "max_utilisation = 0.5\n{}{}",
            block(
                "top/a",
                "hard",
                [0, 0],
                [400, 400],
                "orient = \"N\"\nmax_utilisation = 0.9"
            ),
            block("top/b", "soft", [500, 0], [10, 10], "orient = \"N\"")
        ),
    );
    let ds = diags(&r);
    has(
        &ds,
        "BLK0049",
        &[
            "block top/b: utilisation 1.0000 is above its limit 0.5 (movable area 100, shape area 100, fixed area 0, blocked area 0)",
        ],
    );
    has(
        &ds,
        "BLK0063",
        &["top/a 0.0013 (limit 0.9)", "top/b 1.0000 (limit 0.5)"],
    );
    // No free area left with movable cells is above any limit.
    let mut n = nodes();
    n.push((10, 10, 0, 1, 0, 0, 0, 0));
    let d = design_with(&n, Vec::new(), |_| {});
    let r = resolve(
        &d,
        &block(
            "top/a/m",
            "hard",
            [100, 100],
            [100, 150],
            "orient = \"N\"\nmax_utilisation = 0.9",
        ),
    );
    // A parent counts the movable cells of its children.
    let nested = resolve(
        &d,
        &format!(
            "{}{}",
            block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\""),
            block("top/a/m", "hard", [100, 100], [100, 150], "orient = \"N\"")
        ),
    )
    .unwrap();
    assert_eq!(nested.utilisation[0].movable_area, 300);
    assert_eq!(nested.utilisation[1].movable_area, 100);
    // And the area its children's fixed nodes cover.
    assert_eq!(nested.utilisation[0].fixed_area, 10_000);
    // The macros cover 10000 of 15000; the cell takes 100 of the 5000 left.
    assert_eq!(r.as_ref().unwrap().utilisation[0].fixed_area, 10_000);
    let r = resolve(
        &d,
        &block(
            "top/a/m",
            "hard",
            [100, 100],
            [100, 50],
            "orient = \"N\"\nmax_utilisation = 0.9",
        ),
    );
    has(
        &diags(&r),
        "BLK0049",
        &["block top/a/m: utilisation unbounded is above its limit 0.9"],
    );
}

#[test]
fn a_hard_block_next_to_nodes_of_no_block() {
    let d = design();
    let r = resolve(&d, AB).unwrap();
    let ds = diags(&Ok(r));
    has(
        &ds,
        "BLK0066",
        &["hard block top/a: 1 movable nodes of the top belong to no block"],
    );
    let soft = resolve(
        &d,
        &block("top/a", "soft", [0, 0], [400, 400], "orient = \"N\""),
    )
    .unwrap();
    lacks(&diags(&Ok(soft)), "BLK0066");
}

pub(crate) fn array(more: &str, island: &str) -> String {
    format!(
        "[[macro_array]]\nblock = \"top/a\"\npath = \"top/a/m\"\nanchor = \"block\"\n{more}\n[[macro_array.island]]\ncorner = \"sw\"\n{island}\n"
    )
}

#[test]
fn macro_arrays_place_their_macros() {
    let d = design();
    let isl = "at_um = [0, 0]\nrows = 2\ncols = 1\nchannel_um = [0, 10]\nmirror = \"rows\"\norient = \"N\"";
    let r = resolve(
        &d,
        &format!(
            "{}{}",
            block("top/a", "hard", [500, 500], [400, 400], "orient = \"FN\""),
            array("", isl)
        ),
    )
    .unwrap();
    let (x, y, o) = (col(&r, |c| &c.x), col(&r, |c| &c.y), col(&r, |c| &c.orient));
    assert_eq!((x[2], y[2], o[2]), (800, 500, 1));
    assert_eq!((x[3], y[3], o[3]), (800, 560, 3));
    has(
        &diags(&Ok(r)),
        "BLK0065",
        &[
            "macro_array[0] (block top/a) laid out 2 macros, anchor block: island 0 node 2 to node 3",
        ],
    );
    // Anchored to the die: places in die coordinates, marked.
    let die = "[[macro_array]]\nblock = \"top/a\"\npath = \"top/a/m\"\nanchor = \"die\"\n[[macro_array.island]]\ncorner = \"ne\"\nat_um = [400, 400]\nrows = 1\ncols = 2\npitch_um = [100, 50]\nmirror = \"cols\"\norient = \"N\"\n";
    let r = resolve(
        &d,
        &format!(
            "{}{die}",
            block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\"")
        ),
    )
    .unwrap();
    assert_eq!(col(&r, |c| &c.x)[2..4], [300, 200]);
    assert_eq!(col(&r, |c| &c.y)[2..4], [350, 350]);
    assert_eq!(col(&r, |c| &c.orient)[2..4], [0, 1]);
    assert_eq!(col(&r, |c| &c.anchor)[2..4], [1, 1]);
}

#[test]
fn macro_arrays_that_do_not_fit() {
    let d = design();
    let a = block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\"");
    let cases = [
        (
            "at_um = [0, 0]\nrows = 3\ncols = 1\npitch_um = [100, 60]\nmirror = \"none\"\norient = \"N\"",
            "BLK0045",
            "macro_array[0] (block top/a) has 3 places for 2 macros under top/a/m",
        ),
        (
            "at_um = [0, 0]\nrows = 1\ncols = 2\npitch_um = [50, 60]\nmirror = \"none\"\norient = \"N\"",
            "BLK0047",
            "macro_array[0] (block top/a) island 0: a step of 50 is below the macro size 100 x 50",
        ),
        (
            "at_um = [0, 0]\nrows = 1\ncols = 2\nxs_um = [0, 80]\nys_um = [0]\nmirror = \"none\"\norient = \"N\"",
            "BLK0047",
            "a step of 80",
        ),
        (
            "at_um = [350, 0]\nrows = 1\ncols = 2\npitch_um = [100, 60]\nmirror = \"none\"\norient = \"N\"",
            "BLK0048",
            "macro_array[0] (block top/a) island 0 place 0 (row 0, column 0) is outside the shape of block top/a",
        ),
    ];
    for (isl, code, msg) in cases {
        let r = resolve(&d, &format!("{a}{}", array("", isl)));
        has(&diags(&r), code, &[msg]);
    }
    let mut n = nodes();
    n[3].1 = 60;
    let d = design_with(&n, Vec::new(), |_| {});
    let r = resolve(
        &d,
        &format!(
            "{a}{}",
            array(
                "",
                "at_um = [0, 0]\nrows = 1\ncols = 2\npitch_um = [100, 60]\nmirror = \"none\"\norient = \"N\""
            )
        ),
    );
    has(
        &diags(&r),
        "BLK0046",
        &["macro_array[0] (block top/a): node 2 is 100 x 50, node 3 is 100 x 60"],
    );
    // `size` takes only the macros of one size.
    let r = resolve(
        &d,
        &format!(
            "{a}{}",
            array(
                "size_um = [100, 60]",
                "at_um = [0, 0]\nrows = 1\ncols = 1\npitch_um = [100, 60]\nmirror = \"none\"\norient = \"N\""
            )
        ),
    );
    assert!(r.is_ok(), "{:?}", diags(&r));
    let mut n = nodes();
    n[2].7 = 4;
    let d = design_with(&n, Vec::new(), |_| {});
    let r = resolve(
        &d,
        &format!(
            "{a}{}",
            array(
                "",
                "at_um = [0, 0]\nrows = 1\ncols = 2\npitch_um = [100, 60]\nmirror = \"none\""
            )
        ),
    );
    has(
        &diags(&r),
        "BLK0050",
        &["place 0 (row 0, column 0): node 2 would be in W; give the island an `orient`"],
    );
}

#[test]
fn a_base_part_of_another_netlist() {
    let a = design();
    let b = design_with(&nodes()[..6], Vec::new(), |_| {});
    let r = sc_blocks::resolve(&crate::fixture::file(AB), &a.net, &b.base);
    let e = r.unwrap_err().error;
    assert_eq!(e.code().as_str(), "BND0011");
}

/// A design of `n` cells over 20000 clusters under `top/u0` and `top/u1` (two chunks of the
/// cluster pass, two of the pin pass), every 1000th cell fixed, and a fixed macro in each.
fn big(n: usize) -> (Design, Vec<sc_bundle::Cluster>) {
    let cl: Vec<sc_bundle::Cluster> = (0..20_000)
        .map(|k| sc_bundle::Cluster {
            name: format!("c{k}"),
            path: format!("top/u{}/c{k}", k % 2),
        })
        .collect();
    let mut v = Vec::with_capacity(n + 2);
    for i in 0..n {
        let c = (i % 20_000) as i32;
        let fixed = u8::from(i.is_multiple_of(1000));
        v.push((
            10,
            10,
            0,
            c,
            (i % 300) as i32,
            (i / 300 % 300) as i32,
            fixed,
            u8::from(i % 4 == 3) * 2,
        ));
    }
    v.push((100, 50, 1, 0, 100, 100, 1, 0));
    v.push((100, 50, 1, 1, 100, 200, 1, 2));
    let d = design_full(
        &v,
        vec![base_block("top/u0", vec![[0, 0, 400, 400]], Orient::N)],
        None,
        &cl,
        (1, 2),
        |_| {},
    );
    (d, cl)
}

#[test]
fn the_result_does_not_depend_on_the_thread_count() {
    let (d, _) = big(300_000);
    let good = format!(
        "{}{}",
        block("top/u0", "hard", [500, 500], [400, 400], "orient = \"FS\""),
        block("top/u1", "soft", [0, 0], [400, 400], "orient = \"N\"")
    );
    // Too small for the fixed nodes of top/u1, and a limit it misses: errors in several chunks.
    let bad = format!(
        "{}{}",
        block("top/u0", "hard", [500, 500], [400, 400], "orient = \"FS\""),
        block(
            "top/u1",
            "soft",
            [0, 0],
            [150, 150],
            "orient = \"N\"\nmax_utilisation = 0.1"
        )
    );
    let run = |t: usize, body: &str| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(t)
            .build()
            .unwrap();
        pool.install(|| resolve(&d, body))
    };
    let (one, four) = (run(1, &good).unwrap(), run(4, &good).unwrap());
    assert!(one.nodes.len() > 1 && d.net.pins() > (1 << 18));
    assert_eq!(col(&one, |c| &c.x), col(&four, |c| &c.x));
    assert_eq!(col(&one, |c| &c.y), col(&four, |c| &c.y));
    assert_eq!(col(&one, |c| &c.orient), col(&four, |c| &c.orient));
    assert_eq!(col(&one, |c| &c.node_box), col(&four, |c| &c.node_box));
    assert_eq!(col(&one, |c| &c.block), col(&four, |c| &c.block));
    assert_eq!(one.pin_fix, four.pin_fix);
    assert_eq!(one.utilisation, four.utilisation);
    let msgs = |ds: &[craft_api::diag::Diagnostic]| {
        ds.iter()
            .map(|x| format!("{} {}", x.code().as_str(), x.message))
            .collect::<Vec<_>>()
    };
    assert_eq!(msgs(&one.notes), msgs(&four.notes));
    let (e1, e4) = (run(1, &bad).unwrap_err(), run(4, &bad).unwrap_err());
    let all = |r: &sc_blocks::Refused| {
        let mut v = msgs(std::slice::from_ref(&r.error));
        v.extend(msgs(&r.others));
        v
    };
    assert_eq!(all(&e1), all(&e4));
    assert_eq!(e1.error.code().as_str(), "BLK0041");
}

/// A movable node fits a shape cut in two when the union holds it.
#[test]
fn the_fit_of_a_node_is_decided_on_the_union() {
    let mut n = nodes();
    n[4] = (80, 80, 1, 2, 600, 50, 0, 0);
    let d = design_with(&n, Vec::new(), |_| {});
    let r = resolve(
        &d,
        &format!(
            "{}[[block]]\npath = \"top/b\"\nkind = \"soft\"\nat_um = [500, 0]\nboxes_um = [[0, 0, 100, 50], [0, 50, 100, 100]]\norient = \"N\"\n",
            block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\"")
        ),
    );
    assert!(r.is_ok(), "{:?}", diags(&r));
}

/// The utilisation counts every movable node, the area of every fixed node in the shape and the
/// blockages of the file by one minus their cap.
#[test]
fn utilisation_counts_movable_macros_fixed_nodes_and_blockages() {
    let n = vec![(90, 100, 1, 2, 500, 0, 0, 0), (10, 10, 0, 3, 590, 0, 1, 0)];
    let d = design_with(&n, Vec::new(), |_| {});
    let r = resolve(
        &d,
        &format!(
            "{}[[blockage]]\nbox_um = [500, 50, 600, 100]\ndensity_cap = 0.25\n",
            block("top/b", "soft", [500, 0], [100, 100], "orient = \"N\"")
        ),
    )
    .unwrap();
    let u = &r.utilisation[0];
    assert_eq!(
        (u.movable_area, u.shape_area, u.fixed_area),
        (9000, 10_000, 100)
    );
    // The fixed cell (100) and the blockage (5000 at one minus 0.25) do not overlap.
    assert!((u.blocked_area - 3850.0).abs() < 1e-9);
    assert_eq!(
        u.utilisation.map(|v| (v * 1e6).round()),
        Some((9000.0 / 6150.0 * 1e6_f64).round())
    );
}

/// The base columns that the new part replaces are notes.
#[test]
fn replaced_base_columns_are_notes() {
    let d = design_with(&nodes(), Vec::new(), |w| {
        w.column_all("pin_fix_index", &[3u64]).unwrap();
        w.column_all("pin_fix_dx", &[1]).unwrap();
        w.column_all("pin_fix_dy", &[48]).unwrap();
        w.column_all("node_anchor", &[0u8, 0, 1, 0, 0, 0, 0])
            .unwrap();
    });
    let ds = diags(&resolve(&d, AB));
    has(
        &ds,
        "BLK0071",
        &["the 1 oriented pin offsets of the base part are replaced"],
    );
    has(
        &ds,
        "BLK0072",
        &["the anchor flags of the base part (1 nodes anchored) are replaced"],
    );
}

/// A macro anchored to the die is marked also when it belongs to no block.
#[test]
fn a_die_anchored_macro_of_no_block_is_marked() {
    let mut n = nodes();
    n.push((100, 50, 1, 3, 700, 700, 1, 0));
    let d = design_with(&n, Vec::new(), |_| {});
    let r = resolve(
        &d,
        &format!("{AB}[[macro_rule]]\npath = \"\"\nanchor = \"die\"\n"),
    )
    .unwrap();
    assert_eq!(col(&r, |c| &c.anchor)[7], 1);
    assert_eq!(col(&r, |c| &c.block)[7], -1);
}

/// A pin offset that does not fit 32 bits in the orientation of its node is an error.
#[test]
fn a_pin_offset_out_of_range() {
    let d = design_full(
        &nodes(),
        Vec::new(),
        None,
        &crate::fixture::clusters(),
        (2_000_000_000, 2),
        |_| {},
    );
    has(
        &diags(&resolve(&d, AB)),
        "BLK0051",
        &["pin 3 (node 3) leaves the 32-bit range"],
    );
}

/// The output of `blocks.resolve` may not be the folder of the base part.
#[test]
fn the_output_is_not_the_base_part() {
    let d = design();
    let base = d.dir.path().join("base");
    let e = sc_blocks::resolve::check_out(&base.join("."), &base).unwrap_err();
    assert_eq!(e.code().as_str(), "BLK0052");
    assert!(
        e.message
            .contains("is the folder of the base floorplan part"),
        "{}",
        e.message
    );
    sc_blocks::resolve::check_out(&d.dir.path().join("new"), &base).unwrap();
}

/// A part is given by its manifest: another file name, or a folder, is refused with the path
/// expected; a bare manifest name is a part in the working folder.
#[test]
fn a_part_is_given_by_its_manifest() {
    use sc_blocks::resolve::part_folder;
    let d = design();
    let net = d.dir.path().join("netlist");
    let e = part_folder(&net.join("old.json"), "netlist.json").unwrap_err();
    assert_eq!(e.code().as_str(), "BLK0053");
    assert!(
        e.message
            .contains("old.json is not the manifest of a part; give"),
        "{}",
        e.message
    );
    assert!(e.message.ends_with("netlist/netlist.json"), "{}", e.message);
    let e = part_folder(&net, "netlist.json").unwrap_err();
    assert!(e.message.ends_with("netlist/netlist.json"), "{}", e.message);
    assert_eq!(
        part_folder(&net.join("netlist.json"), "netlist.json").unwrap(),
        net
    );
    assert_eq!(
        part_folder(std::path::Path::new("floorplan.json"), "floorplan.json").unwrap(),
        std::path::Path::new(".")
    );
    // `.` as the output and a bare manifest name as the base part are one folder.
    sc_blocks::resolve::check_out(std::path::Path::new("."), std::path::Path::new("."))
        .unwrap_err();
}

/// Each point of a block counts once in the area taken from the movable nodes, with its
/// strongest claim: a fixed node under its hard halo, overlapping blockages, overlapping fixed
/// nodes.
#[test]
fn taken_area_counts_each_point_once() {
    let util = |n: &[crate::fixture::Node], extra: &str| {
        let d = design_with(n, Vec::new(), |_| {});
        let r = resolve(
            &d,
            &format!(
                "{}{extra}",
                block("top/b", "soft", [500, 0], [100, 100], "orient = \"N\"")
            ),
        )
        .unwrap();
        r.utilisation[0].clone()
    };
    let cell = (10, 10, 0, 2, 600, 600, 0, 0);
    // A fixed 50 x 50 macro under a hard halo of 60 x 60: 3600 taken, 6400 free.
    let u = util(
        &[(50, 50, 1, 2, 500, 0, 1, 0), cell],
        "[[blockage]]\nbox_um = [500, 0, 560, 60]\ndensity_cap = 0.0\n",
    );
    assert!((u.blocked_area - 3600.0).abs() < 1e-9, "{u:?}");
    assert_eq!(u.fixed_area, 2500);
    assert_eq!(u.utilisation, Some(100.0 / 6400.0));
    // Two blockages, caps 0.5 and 0.75, overlapping on 50 x 100: 50 x 100 at 0.5 then
    // 50 x 100 at 0.25 for the second alone, and the overlap counts with the smaller cap.
    let u = util(
        &[cell],
        "[[blockage]]\nbox_um = [500, 0, 550, 100]\ndensity_cap = 0.5\n[[blockage]]\nbox_um = [525, 0, 575, 100]\ndensity_cap = 0.75\n",
    );
    assert!(
        (u.blocked_area - (5000.0 * 0.5 + 2500.0 * 0.25)).abs() < 1e-9,
        "{u:?}"
    );
    // Two fixed nodes overlapping on 25 x 50 count once.
    let u = util(
        &[
            (50, 50, 1, 2, 500, 0, 1, 0),
            (50, 50, 1, 2, 525, 0, 1, 0),
            cell,
        ],
        "",
    );
    assert_eq!(u.fixed_area, 3750);
    assert!((u.blocked_area - 3750.0).abs() < 1e-9, "{u:?}");
}

/// A node whose footprint leaves the 32-bit range is reported once.
#[test]
fn a_node_out_of_range_is_reported_once() {
    let mut n = nodes();
    n[0].4 = 2_147_483_640;
    let d = design_with(
        &n,
        vec![base_block("top/a", vec![[0, 0, 400, 400]], Orient::N)],
        |_| {},
    );
    let ds = diags(&resolve(
        &d,
        &block("top/a", "hard", [0, 0], [400, 400], "orient = \"N\""),
    ));
    assert_eq!(
        ds.iter().filter(|x| x.code().as_str() == "BLK0044").count(),
        1,
        "{ds:?}"
    );
}
