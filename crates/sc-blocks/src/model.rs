//! The types of the constraint file, format `sc.blocks` version 1 (the reference page is
//! `formats/blocks` of the docs).
//!
//! Lengths are in microns, in keys that end in `_um`, as in the pin rule file; each must be a
//! whole number of database units of the netlist part (`dbu_per_um` of its manifest). A shape is
//! `size_um` (a rectangle) or `boxes_um` (rectangles relative to the lower-left corner of their
//! bounding box, which starts at the origin). Orientations are the mirror set `N`, `FN`,
//! `FS` and `S` of `craft_core::geom::Orient`. Routing is the block routing of the floorplan part
//! (`sc_bundle::Routing`), written the same way.

use craft_core::geom::Orient;
use sc_bundle::{BlockKind, Routing};
use serde::{Deserialize, Serialize};

/// The format name in the `format` key.
pub const FORMAT: &str = "sc.blocks";
/// The format version in the `version` key.
pub const VERSION: u32 = 1;

/// One constraint file.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Constraints {
    /// Always [`FORMAT`].
    pub format: String,
    /// Always [`VERSION`].
    pub version: u32,
    /// The highest utilisation of a block shape, for every block without a limit of its own;
    /// none is checked when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_utilisation: Option<f64>,
    /// Masters: a shape and a routing policy that blocks share.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub master: Vec<Master>,
    /// Blocks: hierarchy paths with a shape, a position and rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block: Vec<Block>,
    /// Placement blockages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blockage: Vec<Blockage>,
    /// What the position of the macros under a path is relative to; the first rule that
    /// matches a macro decides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macro_rule: Vec<MacroRule>,
    /// Macros laid out as regular arrays.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macro_array: Vec<MacroArray>,
}

/// A master: the shape and routing policy that its blocks share.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Master {
    /// The name blocks refer to.
    pub name: String,
    /// Width and height of a rectangular shape, microns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_um: Option<[f64; 2]>,
    /// A rectilinear shape: rectangles relative to the lower-left corner, microns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boxes_um: Option<Vec<[f64; 4]>>,
    /// The routing policy for nets that do not belong to the block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<Routing>,
}

/// A block: a hierarchy path with its shape, position and rules.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Block {
    /// The hierarchy path, `/` separated.
    pub path: String,
    /// Hard (members inside, nobody else) or soft (members inside, others allowed).
    pub kind: BlockKind,
    /// The lower-left corner of the bounding box of the shape, microns.
    pub at_um: [f64; 2],
    /// The master whose shape and routing the block takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master: Option<String>,
    /// Width and height of a rectangular shape, microns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_um: Option<[f64; 2]>,
    /// A rectilinear shape: rectangles relative to `at_um`, microns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boxes_um: Option<Vec<[f64; 4]>>,
    /// The orientation; `N` when absent (note `BLK0060`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orient: Option<Orient>,
    /// A density cap over the shape, from 0 (hard) to 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density_cap: Option<f64>,
    /// The routing policy for nets that do not belong to the block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<Routing>,
    /// The highest utilisation of this block's shape; wins over the top-level key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_utilisation: Option<f64>,
}

/// A placement blockage.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Blockage {
    /// `[x0, y0, x1, y1]`, microns.
    pub box_um: [f64; 4],
    /// The density cap, from 0 (hard) to 1.
    pub density_cap: f64,
}

/// What a macro's position is relative to. Either way the macro belongs to the block of its
/// cluster, and the block's shape must hold it.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Anchor {
    /// Relative to the block: the macro moves and mirrors with the block.
    Block,
    /// Relative to the die: the macro keeps its position and orientation.
    Die,
}

/// The anchor of the macros under a path.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MacroRule {
    /// The macros of the clusters at or below this path; `""` matches every macro.
    pub path: String,
    /// `block` or `die`.
    pub anchor: Anchor,
}

/// The corner an island grows from.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Corner {
    /// Lower left: columns to the east, rows to the north.
    Sw,
    /// Lower right: columns to the west, rows to the north.
    Se,
    /// Upper left: columns to the east, rows to the south.
    Nw,
    /// Upper right: columns to the west, rows to the south.
    Ne,
}

/// Alternate mirroring inside an island.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ArrayMirror {
    /// Every macro in the orientation of the island.
    None,
    /// Every second column mirrored about the y axis.
    Cols,
    /// Every second row mirrored about the x axis.
    Rows,
}

/// One island of a macro array: `rows` by `cols` places from a corner.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Island {
    /// The corner point the island grows from: relative to the lower-left corner of the block
    /// in `N` with `anchor = "block"`, in die coordinates with `anchor = "die"`.
    pub at_um: [f64; 2],
    /// Which corner of the island `at_um` is.
    pub corner: Corner,
    /// Rows, 1 or more.
    pub rows: u32,
    /// Columns, 1 or more.
    pub cols: u32,
    /// The step from one place to the next, x and y, microns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_um: Option<[f64; 2]>,
    /// The gap between neighbouring macros, x and y, microns; the step is the macro size plus
    /// the gap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_um: Option<[f64; 2]>,
    /// The offset of each column from `at_um`, away from the corner, microns; with `ys_um`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xs_um: Option<Vec<f64>>,
    /// The offset of each row from `at_um`, away from the corner, microns; with `xs_um`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ys_um: Option<Vec<f64>>,
    /// The places filled, row by row from the corner; `rows * cols` when absent (note
    /// `BLK0061`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// Alternate mirroring.
    pub mirror: ArrayMirror,
    /// The orientation of the macros of the first row and column, which `mirror` alternates
    /// from; the orientation of each macro in the base floorplan part when absent (note
    /// `BLK0062`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orient: Option<Orient>,
}

/// Macros laid out as one or more islands, replacing their positions in the base part. The
/// macros it takes, in node order, fill the islands in order.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MacroArray {
    /// The block the macros belong to; its shape must hold them.
    pub block: String,
    /// The macros of the clusters at or below this path, which is the block path or below it.
    pub path: String,
    /// Only the macros of this width and height, microns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_um: Option<[f64; 2]>,
    /// `block`: islands relative to the block, moving and mirroring with it; `die`: islands
    /// in die coordinates.
    pub anchor: Anchor,
    /// The islands, filled in order.
    pub island: Vec<Island>,
}

/// The keys of each table of the format, by the place of the table: every key the reader
/// knows. A key outside its list is `BLK0004`.
pub mod keys {
    /// The top level.
    pub const TOP: &[&str] = &[
        "format",
        "version",
        "max_utilisation",
        "master",
        "block",
        "blockage",
        "macro_rule",
        "macro_array",
    ];
    /// A `[[master]]`.
    pub const MASTER: &[&str] = &["name", "size_um", "boxes_um", "routing"];
    /// A `[[block]]`.
    pub const BLOCK: &[&str] = &[
        "path",
        "kind",
        "at_um",
        "master",
        "size_um",
        "boxes_um",
        "orient",
        "density_cap",
        "routing",
        "max_utilisation",
    ];
    /// A routing table (`routing = { policy = ..., h = ..., v = ... }`).
    pub const ROUTING: &[&str] = &["policy", "h", "v"];
    /// A `[[blockage]]`.
    pub const BLOCKAGE: &[&str] = &["box_um", "density_cap"];
    /// A `[[macro_rule]]`.
    pub const MACRO_RULE: &[&str] = &["path", "anchor"];
    /// A `[[macro_array]]`.
    pub const MACRO_ARRAY: &[&str] = &["block", "path", "size_um", "anchor", "island"];
    /// A `[[macro_array.island]]`.
    pub const ISLAND: &[&str] = &[
        "at_um",
        "corner",
        "rows",
        "cols",
        "pitch_um",
        "channel_um",
        "xs_um",
        "ys_um",
        "count",
        "mirror",
        "orient",
    ];
}
