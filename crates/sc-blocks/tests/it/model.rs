//! The checks of the model: `BLK0010` to `BLK0033` and the notes of the defaults, each with its
//! message.

use craft_api::diag::Diagnostic;
use sc_blocks::Model;

use crate::fixture::{AB, file, has, lacks};

const DIE: [i32; 4] = [0, 0, 1000, 1000];

fn paths() -> Vec<String> {
    ["top/a", "top/a/m", "top/b", "top/c"]
        .iter()
        .map(|p| (*p).to_owned())
        .collect()
}

fn build(body: &str) -> (Model, Vec<Diagnostic>) {
    Model::build(&file(body), &paths(), DIE, 1)
}

fn diags(body: &str) -> Vec<Diagnostic> {
    build(body).1
}

/// A block of `path` with the extra keys `more`.
fn block(path: &str, more: &str) -> String {
    format!("[[block]]\npath = \"{path}\"\nkind = \"soft\"\n{more}\n")
}

#[test]
fn a_good_file_has_no_error_and_its_tree() {
    let (m, d) = build(&format!(
        "{AB}{}",
        block(
            "top/a/m",
            "at_um = [10, 10]\nsize_um = [100, 100]\norient = \"N\""
        )
    ));
    assert!(
        d.iter()
            .all(|d| d.severity() != craft_api::diag::Severity::Error),
        "{d:?}"
    );
    assert_eq!(m.blocks[2].parent, Some(0));
    assert_eq!(m.cluster_block, vec![0, 2, 1, -1]);
    lacks(&d, "BLK0060");
}

#[test]
fn names_and_paths() {
    let d = diags(&format!(
        "[[master]]\nname = \"m\"\nsize_um = [10, 10]\n[[master]]\nname = \"m\"\nsize_um = [10, 10]\n{}{}{}{}",
        block("top/a", "at_um = [0, 0]\nsize_um = [10, 10]"),
        block("/top/a/", "at_um = [20, 0]\nsize_um = [10, 10]"),
        block("top/x", "at_um = [40, 0]\nsize_um = [10, 10]"),
        block("top/b", "at_um = [60, 0]\nmaster = \"n\""),
    ));
    has(&d, "BLK0010", &["master m is defined twice"]);
    has(&d, "BLK0011", &["block top/a is given twice"]);
    has(&d, "BLK0012", &["block top/x names no cluster"]);
    has(&d, "BLK0013", &["block top/b names master n"]);
    // A scope that holds clusters is a block path too.
    lacks(
        &diags(&block("top", "at_um = [0, 0]\nsize_um = [10, 10]")),
        "BLK0012",
    );
}

#[test]
fn shape_keys_and_empty_shapes() {
    let d = diags(&format!(
        "[[master]]\nname = \"m\"\n{}{}{}{}{}",
        block("top/a", "at_um = [0, 0]"),
        block(
            "top/b",
            "at_um = [0, 0]\nsize_um = [10, 10]\nboxes_um = [[0, 0, 10, 10]]"
        ),
        block("top/c", "at_um = [0, 0]\nsize_um = [0, 10]"),
        block("top/a/m", "at_um = [0, 0]\nboxes_um = [[0, 0, 10, 0]]"),
        block("top", "at_um = [0, 0]\nboxes_um = []"),
    ));
    has(
        &d,
        "BLK0014",
        &["master m gives neither of `size_um` and `boxes_um`"],
    );
    has(
        &d,
        "BLK0014",
        &["block top/a gives 0 of `master`, `size_um` and `boxes_um`"],
    );
    has(&d, "BLK0014", &["block top/b gives 2 of"]);
    has(&d, "BLK0015", &["block top/c has size 0 x 10"]);
    has(
        &d,
        "BLK0015",
        &["block top/a/m has the empty box [0, 0, 10, 0]"],
    );
    has(&d, "BLK0015", &["block top has `boxes_um = []`"]);
}

#[test]
fn rectilinear_shapes() {
    let d = diags(&format!(
        "{}{}{}{}",
        block("top/a", "at_um = [0, 0]\nboxes_um = [[5, 0, 10, 10]]"),
        block(
            "top/b",
            "at_um = [500, 0]\nboxes_um = [[0, 0, 10, 10], [5, 5, 20, 20]]"
        ),
        block(
            "top/c",
            "at_um = [0, 500]\nboxes_um = [[0, 0, 10, 10], [10, 10, 20, 20]]"
        ),
        block(
            "top/a/m",
            &format!(
                "at_um = [0, 0]\nboxes_um = [{}]",
                vec!["[0, 0, 1, 1]"; 257].join(", ")
            )
        ),
    ));
    has(&d, "BLK0016", &["block top/a", "starts at (5, 0)"]);
    has(
        &d,
        "BLK0017",
        &["block top/b", "[0, 0, 10, 10] and [5, 5, 20, 20]"],
    );
    has(&d, "BLK0018", &["block top/c", "2 parts"]);
    has(
        &d,
        "BLK0033",
        &["block top/a/m has 257 rectangles, more than 256"],
    );
    // An L shape is one region.
    let l = diags(&block(
        "top/a",
        "at_um = [0, 0]\nboxes_um = [[0, 0, 20, 10], [0, 10, 10, 20]]",
    ));
    lacks(&l, "BLK0018");
}

#[test]
fn masters_own_the_routing() {
    let d = diags(&format!(
        "[[master]]\nname = \"m\"\nsize_um = [10, 10]\nrouting = {{ policy = \"closed\" }}\n{}",
        block(
            "top/a",
            "at_um = [0, 0]\nmaster = \"m\"\nrouting = { policy = \"closed\" }"
        )
    ));
    has(
        &d,
        "BLK0019",
        &["block top/a gives `routing`, which its master owns"],
    );
}

#[test]
fn orientations_and_ranges() {
    let d = diags(&format!(
        "{}{}",
        block(
            "top/a",
            "at_um = [0, 0]\nsize_um = [10, 20]\norient = \"W\""
        ),
        block(
            "top/b",
            "at_um = [2147483600, 0]\nsize_um = [100, 10]\norient = \"N\""
        ),
    ));
    has(&d, "BLK0020", &["block top/a has orientation W"]);
    has(
        &d,
        "BLK0021",
        &["block top/b at [2147483600, 0] leaves the 32-bit range"],
    );
    let d = diags(&block("top/a", "at_um = [0, 0]\nsize_um = [10, 10]"));
    has(
        &d,
        "BLK0060",
        &["1 blocks have no `orient` and take N (first: top/a)"],
    );
}

#[test]
fn die_parents_and_siblings() {
    let d = diags(&format!(
        "{}{}{}{}",
        block(
            "top/a",
            "at_um = [900, 0]\nsize_um = [200, 10]\norient = \"N\""
        ),
        block(
            "top",
            "at_um = [0, 0]\nsize_um = [800, 800]\norient = \"N\""
        ),
        block(
            "top/b",
            "at_um = [700, 700]\nsize_um = [200, 50]\norient = \"N\""
        ),
        block(
            "top/c",
            "at_um = [750, 720]\nsize_um = [10, 10]\norient = \"N\""
        ),
    ));
    has(
        &d,
        "BLK0022",
        &["block top/a box [900, 0, 1100, 10] is not inside the die [0, 0, 1000, 1000]"],
    );
    has(
        &d,
        "BLK0023",
        &["block top/b box [700, 700, 900, 750] is not inside its parent block top"],
    );
    has(
        &d,
        "BLK0024",
        &["sibling blocks top/b [700, 700, 900, 750] and top/c [750, 720, 760, 730] overlap"],
    );
    // Blocks that only touch do not overlap.
    let t = diags(&format!(
        "{}{}",
        block(
            "top/a",
            "at_um = [0, 0]\nsize_um = [10, 10]\norient = \"N\""
        ),
        block(
            "top/b",
            "at_um = [10, 0]\nsize_um = [10, 10]\norient = \"N\""
        ),
    ));
    lacks(&t, "BLK0024");
}

#[test]
fn caps_capacities_and_limits() {
    let d = diags(&format!(
        "max_utilisation = 0.0\n{}{}",
        block(
            "top/a",
            "at_um = [0, 0]\nsize_um = [10, 10]\ndensity_cap = 1.5\nrouting = { policy = \"over\", h = -1.0, v = 1.0 }"
        ),
        block(
            "top/b",
            "at_um = [20, 0]\nsize_um = [10, 10]\nmax_utilisation = -0.5"
        ),
    ));
    has(&d, "BLK0025", &["block top/a has density_cap 1.5"]);
    has(
        &d,
        "BLK0026",
        &["block top/a has routing capacity h = -1, v = 1"],
    );
    has(&d, "BLK0027", &["max_utilisation -0.5 of block top/b"]);
    has(&d, "BLK0027", &["max_utilisation 0 of the file"]);
}

/// The diagnostics of a file with two macro rules and two arrays, one with every island fault.
fn arrays_and_rules() -> Vec<Diagnostic> {
    let island = |more: &str| {
        format!(
            "[[macro_array.island]]\nat_um = [0, 0]\ncorner = \"sw\"\nrows = 1\ncols = 2\nmirror = \"none\"\n{more}\n"
        )
    };
    diags(&format!(
        "{AB}[[macro_rule]]\npath = \"top/z\"\nanchor = \"die\"\n[[macro_rule]]\npath = \"\"\nanchor = \"block\"\n\
         [[macro_array]]\nblock = \"top/q\"\npath = \"top/q\"\nanchor = \"die\"\n{}\
         [[macro_array]]\nblock = \"top/a\"\npath = \"top/b\"\nsize_um = [0, 5]\nanchor = \"block\"\n{}{}{}{}{}{}{}{}",
        island("pitch_um = [10, 10]"),
        island(""),
        island("pitch_um = [10, 10]\nchannel_um = [1, 1]"),
        island("xs_um = [0, 10]"),
        island("xs_um = [0, 10]\nys_um = [5]"),
        island("channel_um = [-1, 0]"),
        island("pitch_um = [0, 10]"),
        island("pitch_um = [10, 10]\ncount = 3"),
        island("pitch_um = [10, 10]\norient = \"FW\""),
    ))
}

#[test]
fn macro_rules_and_arrays() {
    let d = arrays_and_rules();
    has(
        &d,
        "BLK0028",
        &["macro_rule[0] has path top/z, which names no cluster"],
    );
    lacks(
        &d.iter()
            .filter(|x| x.message.contains("macro_rule[1]"))
            .cloned()
            .collect::<Vec<_>>(),
        "BLK0028",
    );
    has(
        &d,
        "BLK0029",
        &["macro_array[0] (block top/q) names no block of the file"],
    );
    has(
        &d,
        "BLK0030",
        &["macro_array[1] (block top/a) has path top/b, which is not its block or below it"],
    );
    has(
        &d,
        "BLK0030",
        &["macro_array[1] (block top/a) has size [0, 5]"],
    );
    has(
        &d,
        "BLK0031",
        &[
            "macro_array[1].island[0]: give exactly one of `pitch_um`, `channel_um` and `xs_um` with `ys_um`",
        ],
    );
    has(
        &d,
        "BLK0031",
        &["macro_array[1].island[1]: give exactly one"],
    );
    has(
        &d,
        "BLK0031",
        &["macro_array[1].island[2]: `xs_um` and `ys_um` come together"],
    );
    has(
        &d,
        "BLK0031",
        &["macro_array[1].island[3]: `xs_um` has one offset per column"],
    );
    has(
        &d,
        "BLK0031",
        &["macro_array[1].island[4]: `channel_um` is 0 or more"],
    );
    has(
        &d,
        "BLK0031",
        &["macro_array[1].island[5]: `pitch_um` is above 0"],
    );
    has(
        &d,
        "BLK0031",
        &["macro_array[1].island[6]: `count` is from 1 to rows * cols = 2"],
    );
    has(
        &d,
        "BLK0020",
        &["macro_array[1].island[7] has orientation FW"],
    );
    has(
        &d,
        "BLK0061",
        &[
            "8 islands have no `count`",
            "(first: macro_array[0].island[0])",
        ],
    );
    has(
        &d,
        "BLK0062",
        &[
            "8 islands have no `orient`",
            "(first: macro_array[0].island[0])",
        ],
    );
}

#[test]
fn islands_without_rows_or_without_any() {
    let rows0 = diags(&format!(
        "{AB}[[macro_array]]\nblock = \"top/a\"\npath = \"top/a\"\nanchor = \"die\"\n[[macro_array.island]]\nat_um = [0, 0]\ncorner = \"sw\"\nrows = 0\ncols = 2\npitch_um = [1, 1]\nmirror = \"none\"\n"
    ));
    has(&rows0, "BLK0031", &["`rows` and `cols` are 1 or more"]);
    let none = diags(&format!(
        "{AB}[[macro_array]]\nblock = \"top/a\"\npath = \"top/a\"\nanchor = \"die\"\nisland = []\n"
    ));
    has(
        &none,
        "BLK0031",
        &["macro_array[0] (block top/a) has no island"],
    );
}

#[test]
fn blockages() {
    let d = diags(
        "[[blockage]]\nbox_um = [0, 0, 0, 10]\ndensity_cap = 0.0\n[[blockage]]\nbox_um = [0, 0, 10, 10]\ndensity_cap = 2.0\n[[blockage]]\nbox_um = [990, 0, 1010, 10]\ndensity_cap = 0.0\n[[blockage]]\nbox_um = [0, 0, 10, 10]\ndensity_cap = 1.0\n",
    );
    has(&d, "BLK0032", &["blockage[0] has box [0, 0, 0, 10]"]);
    has(
        &d,
        "BLK0032",
        &["blockage[1] has box [0, 0, 10, 10] and density_cap 2"],
    );
    has(&d, "BLK0032", &["blockage[2] has box [990, 0, 1010, 10]"]);
    assert!(!d.iter().any(|x| x.message.contains("blockage[3]")));
}

/// Lengths are microns and must be whole database units of the netlist part.
#[test]
fn lengths_off_the_database_unit_grid() {
    let c = file(&block(
        "top/a",
        "at_um = [0.0005, 0]\nsize_um = [0.4, 0.4]\norient = \"N\"",
    ));
    let (m, d) = Model::build(&c, &paths(), DIE, 1000);
    has(
        &d,
        "BLK0034",
        &["block[0] (top/a).at_um has 0.0005 um", "(1000 per micron)"],
    );
    // 0.4 um is 400 database units.
    let c = file(&block(
        "top/a",
        "at_um = [0.1, 0]\nsize_um = [0.4, 0.4]\norient = \"N\"",
    ));
    let (m2, d2) = Model::build(&c, &paths(), DIE, 1000);
    lacks(&d2, "BLK0034");
    assert_eq!(m2.blocks[0].bbox.width(), 400);
    assert_eq!(m2.blocks[0].bbox.lo.x, 100);
    let _ = m;
}

/// An island that alternates its mirroring needs an orientation to start from.
#[test]
fn an_island_that_alternates_needs_an_orientation() {
    let island = |more: &str| {
        format!(
            "{AB}[[macro_array]]\nblock = \"top/a\"\npath = \"top/a\"\nanchor = \"die\"\n[[macro_array.island]]\nat_um = [0, 0]\ncorner = \"sw\"\nrows = 1\ncols = 2\npitch_um = [10, 10]\n{more}\n"
        )
    };
    has(
        &diags(&island("mirror = \"cols\"")),
        "BLK0035",
        &["macro_array[0].island[0] alternates its mirroring without `orient`"],
    );
    lacks(
        &diags(&island("mirror = \"cols\"\norient = \"N\"")),
        "BLK0035",
    );
    lacks(&diags(&island("mirror = \"none\"")), "BLK0035");
}
