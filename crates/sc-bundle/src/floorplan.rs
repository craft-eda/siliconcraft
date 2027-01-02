//! The floorplan part (`sc.place.floorplan` v1): die, rows, blocks, blockages, fixed
//! positions, per-node box sets (a node's box is a union of rectangles when the optional
//! `box_set_start` CSR is given, one rectangle otherwise), die anchors and pin offsets of
//! mirrored macros.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use craft_core::geom::Orient;

use crate::column::{
    ColumnEntry, ColumnWriter, Dtype, Registry, hex, parse_hex, read_opt, read_req,
};
use crate::manifest::{self, expect_len, len_of};
use crate::netlist::Netlist;
use crate::{Diag, Hash, codes};

/// The format name of the floorplan part.
pub const FLOORPLAN_FORMAT: &str = "sc.place.floorplan";
/// The format version of the floorplan part.
pub const FLOORPLAN_VERSION: u32 = 1;
/// The manifest file name of the floorplan part.
pub const FLOORPLAN_FILE: &str = "floorplan.json";

/// The columns of the floorplan part: name, dtype, required.
pub const FLOORPLAN_COLUMNS: &[(&str, &str, bool)] = &[
    ("node_x", "i32", true),
    ("node_y", "i32", true),
    ("node_fixed", "u8", true),
    ("node_orient", "u8", true),
    ("node_box", "u32", true),
    ("box", "i32", true),
    ("node_block", "i32", true),
    ("pin_fix_index", "u64", false),
    ("pin_fix_dx", "i32", false),
    ("pin_fix_dy", "i32", false),
    ("blockage_box", "i32", false),
    ("blockage_cap", "f32", false),
    ("rows", "i32", false),
    ("node_anchor", "u8", false),
    ("box_set_start", "u32", false),
];

/// The orientations in the order of their codes in `node_orient`: code `i` is `ORIENT_CODES[i]`.
/// Codes 0 to 3 are the mirror set (bit 0 flips x, bit 1 flips y); 4 to 7 are turned.
pub const ORIENT_CODES: [Orient; 8] = [
    Orient::N,
    Orient::FN,
    Orient::FS,
    Orient::S,
    Orient::W,
    Orient::FW,
    Orient::E,
    Orient::FE,
];

/// The `node_orient` code of an orientation.
#[must_use]
pub fn orient_code(o: Orient) -> u8 {
    match o {
        Orient::N => 0,
        Orient::FN => 1,
        Orient::FS => 2,
        Orient::S => 3,
        Orient::W => 4,
        Orient::FW => 5,
        Orient::E => 6,
        Orient::FE => 7,
    }
}

/// The orientation of a `node_orient` code, `None` above 7.
#[must_use]
pub fn orient_of_code(c: u8) -> Option<Orient> {
    ORIENT_CODES.get(usize::from(c)).copied()
}

/// Uniform rows: `count` rows of `sites` sites from (`x0`, `y0`), one above the other.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rows {
    /// Row height.
    pub height: i32,
    /// Site width (and step).
    pub site: i32,
    /// Number of rows.
    pub count: u32,
    /// Left edge of every row.
    pub x0: i32,
    /// Bottom of the first row.
    pub y0: i32,
    /// Sites per row.
    pub sites: u32,
}

/// Hard: members inside and nobody else. Soft: members inside, others allowed.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum BlockKind {
    /// Members inside, nobody else.
    Hard,
    /// Members inside, others allowed.
    Soft,
}

/// The routing policy of a block for nets that do not belong to it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(tag = "policy", rename_all = "lowercase", deny_unknown_fields)]
pub enum Routing {
    /// Foreign nets go around.
    Closed,
    /// Foreign nets may cross; capacity per direction in tracks per micron of the block edge
    /// crossed, so the number of nets scales with the block size.
    Feedthrough {
        /// Nets crossing west to east, per micron of block height.
        h: f64,
        /// Nets crossing south to north, per micron of block width.
        v: f64,
    },
    /// Foreign nets may route above; capacity per direction in tracks per micron, as for
    /// `Feedthrough`.
    Over {
        /// Nets passing west to east, per micron of block height.
        h: f64,
        /// Nets passing south to north, per micron of block width.
        v: f64,
    },
}

/// A block of the floorplan.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Block {
    /// The id; `node_block` holds it. Equal to the index in the block table.
    pub id: u32,
    /// The hierarchy path.
    pub path: String,
    /// The parent block id; `null` for none. Required.
    #[serde(deserialize_with = "required")]
    pub parent: Option<u32>,
    /// The master the block is an instance of; `null` for none. Required.
    #[serde(deserialize_with = "required")]
    pub master: Option<String>,
    /// The orientation.
    pub orient: Orient,
    /// The boxes `[x0, y0, x1, y1]`; one for a rectangle, more for a rectilinear block.
    pub boxes: Vec<[i32; 4]>,
    /// Hard or soft.
    pub kind: BlockKind,
    /// The density cap; `null` for none. Required.
    #[serde(deserialize_with = "required")]
    pub density_cap: Option<f32>,
    /// The routing policy; `null` for none stated. Required.
    #[serde(deserialize_with = "required")]
    pub routing: Option<Routing>,
}

/// A field that must be present and may be `null`: serde takes a missing `Option` field as
/// `None` unless the field has a `deserialize_with`.
fn required<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d)
}

/// The header of a floorplan part (everything but the columns).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FloorplanHeader {
    /// The die `[x0, y0, x1, y1]`.
    pub die: [i32; 4],
    /// Uniform rows, or `None` when the `rows` column holds the general form.
    #[serde(deserialize_with = "required")]
    pub rows: Option<Rows>,
    /// The block table; `node_block` indexes it.
    pub blocks: Vec<Block>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FloorplanManifest {
    format: String,
    version: u32,
    netlist: String,
    die: [i32; 4],
    #[serde(deserialize_with = "required")]
    rows: Option<Rows>,
    blocks: Vec<Block>,
    columns: BTreeMap<String, ColumnEntry>,
}

/// A floorplan part read into memory, checked.
pub struct Floorplan {
    dir: PathBuf,
    hash: Hash,
    netlist: Hash,
    header: FloorplanHeader,
    columns: BTreeMap<String, ColumnEntry>,
    node_x: Vec<i32>,
    node_y: Vec<i32>,
    node_fixed: Vec<u8>,
    node_orient: Vec<u8>,
    node_box: Vec<u32>,
    boxes: Vec<i32>,
    node_block: Vec<i32>,
    pin_fix_index: Vec<u64>,
    pin_fix_dx: Vec<i32>,
    pin_fix_dy: Vec<i32>,
    blockage_box: Vec<i32>,
    blockage_cap: Vec<f32>,
    rows: Vec<i32>,
    node_anchor: Vec<u8>,
    box_set_start: Vec<u32>,
}

/// Box sets: from 0, each set at least one box, ending at the box count.
fn check_box_sets(start: &[u32], nboxes: u64) -> Result<(), Diag> {
    if start.is_empty() {
        return Ok(());
    }
    if start[0] != 0
        || u64::from(start[start.len() - 1]) != nboxes
        || start.windows(2).any(|w| w[1] <= w[0])
    {
        return Err(Diag::new(
            codes::COLUMN_VALUE,
            format!("`box_set_start` must run from 0 to the {nboxes} boxes with no empty set"),
        ));
    }
    if start[1] != 1 {
        return Err(Diag::new(
            codes::COLUMN_VALUE,
            "box set 0 (the die) is one box",
        ));
    }
    Ok(())
}

/// Block ids equal their index and parents name a block of the table.
fn check_blocks(blocks: &[Block]) -> Result<(), Diag> {
    let bad = |m: String| Err(Diag::new(codes::MANIFEST_VALUE, m));
    // Every id and parent first, so the walk below only follows parents in the table.
    for (i, b) in blocks.iter().enumerate() {
        if b.id as usize != i || b.parent.is_some_and(|p| p as usize >= blocks.len()) {
            return bad(format!(
                "block {i}: id {} or parent {:?} is not valid; the id is the index and the parent names a block",
                b.id, b.parent
            ));
        }
    }
    if let Some(i) = parent_cycle(blocks) {
        return bad(format!("block {i}: its parents form a cycle"));
    }
    for (i, b) in blocks.iter().enumerate() {
        if let Some(r) = b.boxes.iter().find(|r| inverted(r)) {
            return bad(format!("block {i}: box {r:?} has x0 > x1 or y0 > y1"));
        }
        if b.density_cap
            .is_some_and(|c| !(c.is_finite() && (0.0..=1.0).contains(&c)))
        {
            return bad(format!(
                "block {i}: density_cap {:?} is not from 0 to 1",
                b.density_cap
            ));
        }
        if let Some(Routing::Feedthrough { h, v } | Routing::Over { h, v }) = b.routing
            && !(h.is_finite() && v.is_finite() && h >= 0.0 && v >= 0.0)
        {
            return bad(format!(
                "block {i}: routing capacity h {h}, v {v} is not a number of 0 or more"
            ));
        }
    }
    Ok(())
}

/// The first block whose parent chain has a cycle (a block that is its own parent included),
/// by one walk with visit states: each block is entered once, so the work is linear in the
/// table. Parents are in the table.
fn parent_cycle(blocks: &[Block]) -> Option<usize> {
    #[derive(Clone, Copy, PartialEq)]
    enum Visit {
        New,
        OnPath,
        Done,
    }
    let mut state = vec![Visit::New; blocks.len()];
    let mut path = Vec::new();
    for i in 0..blocks.len() {
        let mut at = Some(i);
        while let Some(j) = at {
            match state[j] {
                Visit::Done => break,
                Visit::OnPath => return Some(i),
                Visit::New => {
                    state[j] = Visit::OnPath;
                    path.push(j);
                    at = blocks[j].parent.map(|p| p as usize);
                }
            }
        }
        for j in path.drain(..) {
            state[j] = Visit::Done;
        }
    }
    None
}

/// True for a box `[x0, y0, x1, y1]` with `x0 > x1` or `y0 > y1`.
fn inverted(r: &[i32; 4]) -> bool {
    r[0] > r[2] || r[1] > r[3]
}

/// The header values: a die of positive area, uniform rows of positive height and site width,
/// and the block table.
fn check_header(die: [i32; 4], rows: Option<&Rows>, blocks: &[Block]) -> Result<(), Diag> {
    if die[0] >= die[2] || die[1] >= die[3] {
        return Err(Diag::new(
            codes::MANIFEST_VALUE,
            format!("die {die:?} has no area"),
        ));
    }
    if let Some(r) = rows
        && (r.height <= 0 || r.site <= 0)
    {
        return Err(Diag::new(
            codes::MANIFEST_VALUE,
            format!(
                "rows: height {} and site {} must be above 0",
                r.height, r.site
            ),
        ));
    }
    check_blocks(blocks)
}

/// The boxes of `box`, `blockage_box` and `rows`, and the blockage caps (from 0 to 1).
fn check_geometry(
    boxes: &[i32],
    blockage_box: &[i32],
    blockage_cap: &[f32],
    rows: &[i32],
) -> Result<(), Diag> {
    check_box_column("box", boxes)?;
    check_box_column("blockage_box", blockage_box)?;
    check_box_column("rows", rows)?;
    if let Some(bad) = blockage_cap
        .par_iter()
        .position_first(|c| !(c.is_finite() && (0.0..=1.0).contains(c)))
    {
        return Err(Diag::new(
            codes::COLUMN_VALUE,
            format!(
                "blockage {bad}: cap {} is not from 0 to 1",
                blockage_cap[bad]
            ),
        ));
    }
    Ok(())
}

/// The first box of a column of boxes (`x0, y0, x1, y1` each) with `x0 > x1` or `y0 > y1`.
fn check_box_column(name: &str, v: &[i32]) -> Result<(), Diag> {
    let (boxes, _) = v.as_chunks::<4>();
    if let Some(bad) = boxes.par_iter().position_first(inverted) {
        return Err(Diag::new(
            codes::COLUMN_VALUE,
            format!(
                "column `{name}`: box {bad} {:?} has x0 > x1 or y0 > y1",
                boxes[bad]
            ),
        ));
    }
    Ok(())
}

fn multiple_of_4(name: &str, n: u64) -> Result<u64, Diag> {
    if n.is_multiple_of(4) {
        Ok(n)
    } else {
        Err(Diag::new(
            codes::COLUMN_LENGTH,
            format!("column `{name}` has {n} values, not a multiple of 4"),
        ))
    }
}

/// The node columns of a floorplan part that every part has.
struct NodeCols {
    x: Vec<i32>,
    y: Vec<i32>,
    fixed: Vec<u8>,
    orient: Vec<u8>,
    set: Vec<u32>,
    block: Vec<i32>,
}

/// Reads the node columns at once (each hash also runs on all threads); an error is that of the
/// first column in the order of [`NodeCols`], so it does not depend on the thread count.
#[allow(clippy::similar_names, reason = "the x and y columns")]
fn read_node_columns(
    dir: &Path,
    cols: &BTreeMap<String, ColumnEntry>,
    nodes: u64,
) -> Result<NodeCols, Diag> {
    let ((node_x, node_y), ((node_fixed, node_orient), (node_box, node_block))) = rayon::join(
        || {
            rayon::join(
                || read_req::<i32>(dir, cols, "node_x", nodes),
                || read_req::<i32>(dir, cols, "node_y", nodes),
            )
        },
        || {
            rayon::join(
                || {
                    rayon::join(
                        || read_req::<u8>(dir, cols, "node_fixed", nodes),
                        || read_req::<u8>(dir, cols, "node_orient", nodes),
                    )
                },
                || {
                    rayon::join(
                        || read_req::<u32>(dir, cols, "node_box", nodes),
                        || read_req::<i32>(dir, cols, "node_block", nodes),
                    )
                },
            )
        },
    );
    Ok(NodeCols {
        x: node_x?,
        y: node_y?,
        fixed: node_fixed?,
        orient: node_orient?,
        set: node_box?,
        block: node_block?,
    })
}

/// The optional `box_set_start` of `nboxes` boxes, checked, and the number of box sets.
fn read_box_sets(
    dir: &Path,
    cols: &BTreeMap<String, ColumnEntry>,
    nboxes: u64,
) -> Result<(Vec<u32>, u64), Diag> {
    if nboxes == 0 {
        return Err(Diag::new(
            codes::COLUMN_LENGTH,
            "column `box` is empty; box 0 is the die",
        ));
    }
    if nboxes > u64::from(u32::MAX) {
        return Err(Diag::new(
            codes::COUNT_RANGE,
            format!("{nboxes} boxes do not fit the u32 `node_box`"),
        ));
    }
    let start: Vec<u32> = read_opt(dir, cols, "box_set_start", |n| {
        if n < 2 || n > nboxes + 1 {
            Err(Diag::new(
                codes::COLUMN_LENGTH,
                format!("column `box_set_start` has {n} values for {nboxes} boxes"),
            ))
        } else {
            Ok(n)
        }
    })?
    .unwrap_or_default();
    check_box_sets(&start, nboxes)?;
    let nsets = if start.is_empty() {
        nboxes
    } else {
        start.len() as u64 - 1
    };
    Ok((start, nsets))
}

/// The optional columns of mirrored pins: `pin_fix_index`, `pin_fix_dx` and `pin_fix_dy`, all
/// three or none.
type PinFix = (Vec<u64>, Vec<i32>, Vec<i32>);

#[allow(clippy::similar_names, reason = "the x and y offset columns")]
fn read_pin_fix(dir: &Path, cols: &BTreeMap<String, ColumnEntry>) -> Result<PinFix, Diag> {
    let k = len_of(cols, "pin_fix_index");
    let present = [
        k.is_some(),
        cols.contains_key("pin_fix_dx"),
        cols.contains_key("pin_fix_dy"),
    ];
    if present.iter().any(|p| *p) && !present.iter().all(|p| *p) {
        return Err(Diag::new(
            codes::COLUMN_MISSING,
            "`pin_fix_index`, `pin_fix_dx` and `pin_fix_dy` come together",
        ));
    }
    let k = k.unwrap_or(0);
    let index: Vec<u64> = read_opt(dir, cols, "pin_fix_index", Ok)?.unwrap_or_default();
    let dx =
        read_opt(dir, cols, "pin_fix_dx", |n| expect_len("pin_fix_dx", n, k))?.unwrap_or_default();
    let dy =
        read_opt(dir, cols, "pin_fix_dy", |n| expect_len("pin_fix_dy", n, k))?.unwrap_or_default();
    Ok((index, dx, dy))
}

/// The optional blockage columns, `blockage_box` and `blockage_cap`, both or none.
fn read_blockages(
    dir: &Path,
    cols: &BTreeMap<String, ColumnEntry>,
) -> Result<(Vec<i32>, Vec<f32>), Diag> {
    let nb = len_of(cols, "blockage_cap");
    if nb.is_some() != cols.contains_key("blockage_box") {
        return Err(Diag::new(
            codes::COLUMN_MISSING,
            "`blockage_box` and `blockage_cap` come together",
        ));
    }
    let nb = nb.unwrap_or(0);
    let cap = read_opt(dir, cols, "blockage_cap", Ok)?.unwrap_or_default();
    let nb4 = nb.checked_mul(4).ok_or_else(|| {
        Diag::new(
            codes::COUNT_RANGE,
            format!("{nb} blockages do not fit a column"),
        )
    })?;
    let boxes = read_opt(dir, cols, "blockage_box", |n| {
        expect_len("blockage_box", n, nb4)
    })?
    .unwrap_or_default();
    Ok((boxes, cap))
}

/// The references of the node columns: box sets, fixed flags, orientation codes and blocks.
/// Each check names the first bad node, at any thread count.
fn check_node_values(
    node_box: &[u32],
    node_fixed: &[u8],
    node_orient: &[u8],
    node_block: &[i32],
    nsets: u64,
    blocks: usize,
) -> Result<(), Diag> {
    if let Some(bad) = node_box
        .par_iter()
        .position_first(|&b| u64::from(b) >= nsets)
    {
        return Err(Diag::new(
            codes::COLUMN_VALUE,
            format!(
                "node {bad}: box set {} past the {nsets} sets",
                node_box[bad]
            ),
        ));
    }
    if let Some(bad) = node_fixed.par_iter().position_first(|&f| f > 1) {
        return Err(Diag::new(
            codes::COLUMN_VALUE,
            format!("node {bad}: fixed flag {} above 1", node_fixed[bad]),
        ));
    }
    if let Some(bad) = node_orient.par_iter().position_first(|&o| o > 7) {
        return Err(Diag::new(
            codes::COLUMN_VALUE,
            format!("node {bad}: orientation code {} above 7", node_orient[bad]),
        ));
    }
    let nblocks = i64::try_from(blocks).unwrap_or(i64::MAX);
    if let Some(bad) = node_block
        .par_iter()
        .position_first(|&b| b < -1 || i64::from(b) >= nblocks)
    {
        return Err(Diag::new(
            codes::COLUMN_VALUE,
            format!("node {bad}: block {} out of range", node_block[bad]),
        ));
    }
    Ok(())
}

/// The manifest of a floorplan part without its columns.
#[derive(Clone, Debug)]
pub struct FloorplanInfo {
    /// Die, rows and block table.
    pub header: FloorplanHeader,
    /// The hash of the netlist part it belongs to.
    pub netlist: Hash,
    /// The blake3 hash of `floorplan.json`.
    pub hash: Hash,
    /// The node count (the length of `node_x`).
    pub nodes: u64,
    /// The column table (file, dtype, length and hash of each column), to bound the part by
    /// before it is opened.
    pub columns: BTreeMap<String, ColumnEntry>,
}

impl Floorplan {
    /// Reads and checks the manifest of the floorplan part in `dir` (format, column table,
    /// netlist hash, block ids); no column is read.
    ///
    /// # Errors
    ///
    /// A manifest that is not valid.
    pub fn read_info(dir: &Path) -> Result<FloorplanInfo, Diag> {
        let path = dir.join(FLOORPLAN_FILE);
        let (m, hash): (FloorplanManifest, Hash) = manifest::read(&path)?;
        manifest::check_format(
            &path,
            &m.format,
            m.version,
            FLOORPLAN_FORMAT,
            FLOORPLAN_VERSION,
        )?;
        manifest::check_columns(&m.columns, FLOORPLAN_COLUMNS)?;
        let netlist = parse_hex(&m.netlist, "floorplan.netlist")?;
        check_header(m.die, m.rows.as_ref(), &m.blocks)?;
        Ok(FloorplanInfo {
            nodes: len_of(&m.columns, "node_x").unwrap_or(0),
            header: FloorplanHeader {
                die: m.die,
                rows: m.rows,
                blocks: m.blocks,
            },
            netlist,
            hash,
            columns: m.columns,
        })
    }

    /// Opens and checks the floorplan part in `dir`. Use [`Floorplan::check_netlist`] to
    /// check it against its netlist.
    ///
    /// # Errors
    ///
    /// Any code of this crate.
    #[allow(clippy::similar_names, reason = "the x and y columns")]
    pub fn open(dir: &Path) -> Result<Floorplan, Diag> {
        let path = dir.join(FLOORPLAN_FILE);
        let (m, hash): (FloorplanManifest, Hash) = manifest::read(&path)?;
        manifest::check_format(
            &path,
            &m.format,
            m.version,
            FLOORPLAN_FORMAT,
            FLOORPLAN_VERSION,
        )?;
        manifest::check_columns(&m.columns, FLOORPLAN_COLUMNS)?;
        let netlist = parse_hex(&m.netlist, "floorplan.netlist")?;
        check_header(m.die, m.rows.as_ref(), &m.blocks)?;
        let cols = &m.columns;
        let nodes = len_of(cols, "node_x").unwrap_or(0);
        if nodes > u64::from(u32::MAX) {
            return Err(Diag::new(
                codes::COUNT_RANGE,
                format!("{nodes} nodes exceed u32"),
            ));
        }
        let NodeCols {
            x: node_x,
            y: node_y,
            fixed: node_fixed,
            orient: node_orient,
            set: node_box,
            block: node_block,
        } = read_node_columns(dir, cols, nodes)?;
        let box_len = multiple_of_4("box", len_of(cols, "box").unwrap_or(0))?;
        let boxes: Vec<i32> = read_req(dir, cols, "box", box_len)?;
        let (pin_fix_index, pin_fix_dx, pin_fix_dy) = read_pin_fix(dir, cols)?;
        let (blockage_box, blockage_cap) = read_blockages(dir, cols)?;
        let rows = read_opt(dir, cols, "rows", |n| multiple_of_4("rows", n))?.unwrap_or_default();
        check_geometry(&boxes, &blockage_box, &blockage_cap, &rows)?;
        let node_anchor: Vec<u8> = read_opt(dir, cols, "node_anchor", |n| {
            expect_len("node_anchor", n, nodes)
        })?
        .unwrap_or_default();
        if let Some(bad) = node_anchor.par_iter().position_first(|&a| a > 1) {
            return Err(Diag::new(
                codes::COLUMN_VALUE,
                format!("node {bad}: anchor {} above 1", node_anchor[bad]),
            ));
        }
        let (box_set_start, nsets) = read_box_sets(dir, cols, box_len / 4)?;
        check_node_values(
            &node_box,
            &node_fixed,
            &node_orient,
            &node_block,
            nsets,
            m.blocks.len(),
        )?;
        if let Some(bad) = pin_fix_index
            .par_windows(2)
            .position_first(|w| w[1] <= w[0])
        {
            return Err(Diag::new(
                codes::COLUMN_VALUE,
                format!("`pin_fix_index` does not increase at entry {}", bad + 1),
            ));
        }
        Ok(Floorplan {
            dir: dir.to_path_buf(),
            hash,
            netlist,
            header: FloorplanHeader {
                die: m.die,
                rows: m.rows,
                blocks: m.blocks,
            },
            columns: m.columns,
            node_x,
            node_y,
            node_fixed,
            node_orient,
            node_box,
            boxes,
            node_block,
            pin_fix_index,
            pin_fix_dx,
            pin_fix_dy,
            blockage_box,
            blockage_cap,
            rows,
            node_anchor,
            box_set_start,
        })
    }

    /// Checks that this part belongs to `n`: the netlist hash, the node count and the pin
    /// indices of `pin_fix_index`.
    ///
    /// # Errors
    ///
    /// [`codes::PART_MISMATCH`], [`codes::COLUMN_LENGTH`], [`codes::COLUMN_VALUE`].
    pub fn check_netlist(&self, n: &Netlist) -> Result<(), Diag> {
        if self.netlist != n.manifest_hash() {
            return Err(Diag::new(
                codes::PART_MISMATCH,
                format!(
                    "floorplan names netlist {}, given {}",
                    hex(&self.netlist),
                    hex(&n.manifest_hash())
                ),
            ));
        }
        expect_len("node_x", self.node_x.len() as u64, n.nodes() as u64)?;
        if let Some(&last) = self.pin_fix_index.last()
            && last >= n.pins() as u64
        {
            return Err(Diag::new(
                codes::COLUMN_VALUE,
                format!("`pin_fix_index` {last} past the {} pins", n.pins()),
            ));
        }
        Ok(())
    }

    /// The directory of the part.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    /// The blake3 hash of `floorplan.json`.
    #[must_use]
    pub fn manifest_hash(&self) -> Hash {
        self.hash
    }
    /// The hash of the netlist part this floorplan belongs to.
    #[must_use]
    pub fn netlist_hash(&self) -> Hash {
        self.netlist
    }
    /// The header (die, rows, blocks).
    #[must_use]
    pub fn header(&self) -> &FloorplanHeader {
        &self.header
    }
    /// The die `[x0, y0, x1, y1]`.
    #[must_use]
    pub fn die(&self) -> [i32; 4] {
        self.header.die
    }
    /// The uniform rows, if the part has them.
    #[must_use]
    pub fn rows(&self) -> Option<&Rows> {
        self.header.rows.as_ref()
    }
    /// The general row table, x0, y0, x1, y1 per row; empty when absent.
    #[must_use]
    pub fn row_boxes(&self) -> &[i32] {
        &self.rows
    }
    /// The block table.
    #[must_use]
    pub fn blocks(&self) -> &[Block] {
        &self.header.blocks
    }
    /// The column entries of the manifest.
    #[must_use]
    pub fn columns(&self) -> &BTreeMap<String, ColumnEntry> {
        &self.columns
    }
    /// Lower-left x (start position; the position of a fixed node).
    #[must_use]
    pub fn node_x(&self) -> &[i32] {
        &self.node_x
    }
    /// Lower-left y.
    #[must_use]
    pub fn node_y(&self) -> &[i32] {
        &self.node_y
    }
    /// 1 for a fixed node.
    #[must_use]
    pub fn node_fixed(&self) -> &[u8] {
        &self.node_fixed
    }
    /// Orientation code, see [`orient_of_code`].
    #[must_use]
    pub fn node_orient(&self) -> &[u8] {
        &self.node_orient
    }
    /// Box set of each node: an index into [`Floorplan::box_set_start`], or into
    /// [`Floorplan::boxes`] when that column is absent (every set one box). Set 0 is the die.
    #[must_use]
    pub fn node_box(&self) -> &[u32] {
        &self.node_box
    }
    /// The CSR of the box sets into [`Floorplan::boxes`] (sets plus one entries; set `s` is
    /// boxes `start[s]..start[s + 1]`); empty when absent, which means set `s` is box `s`.
    #[must_use]
    pub fn box_set_start(&self) -> &[u32] {
        &self.box_set_start
    }
    /// The boxes of set `s` (x0, y0, x1, y1 each), empty past the sets.
    #[must_use]
    pub fn box_set(&self, s: u32) -> &[i32] {
        let s = s as usize;
        let (a, b) = if self.box_set_start.is_empty() {
            (s, s + 1)
        } else if s + 1 < self.box_set_start.len() {
            (
                self.box_set_start[s] as usize,
                self.box_set_start[s + 1] as usize,
            )
        } else {
            return &[];
        };
        self.boxes.get(4 * a..4 * b).unwrap_or(&[])
    }
    /// The boxes, x0, y0, x1, y1 each; box 0 is the die.
    #[must_use]
    pub fn boxes(&self) -> &[i32] {
        &self.boxes
    }
    /// Innermost block id of each node, -1 for none.
    #[must_use]
    pub fn node_block(&self) -> &[i32] {
        &self.node_block
    }
    /// Pins whose offsets are replaced (mirrored macros), increasing.
    #[must_use]
    pub fn pin_fix_index(&self) -> &[u64] {
        &self.pin_fix_index
    }
    /// The replacing x offsets.
    #[must_use]
    pub fn pin_fix_dx(&self) -> &[i32] {
        &self.pin_fix_dx
    }
    /// The replacing y offsets.
    #[must_use]
    pub fn pin_fix_dy(&self) -> &[i32] {
        &self.pin_fix_dy
    }
    /// Blockage boxes, x0, y0, x1, y1 each.
    #[must_use]
    pub fn blockage_box(&self) -> &[i32] {
        &self.blockage_box
    }
    /// Blockage density caps; 0 is a hard blockage.
    #[must_use]
    pub fn blockage_cap(&self) -> &[f32] {
        &self.blockage_cap
    }
    /// 1 for a node anchored to the die (a fixed position outside block ownership: it does
    /// not move with a block and has the die box); empty when the column is absent, which
    /// means no node is anchored to the die.
    #[must_use]
    pub fn node_anchor(&self) -> &[u8] {
        &self.node_anchor
    }
}

/// Writes a floorplan part.
pub struct FloorplanWriter {
    dir: PathBuf,
    netlist: Hash,
    header: FloorplanHeader,
    registry: Registry,
}

impl FloorplanWriter {
    /// Starts a floorplan part in `dir` for the netlist part with manifest hash `netlist`.
    ///
    /// # Errors
    ///
    /// [`codes::IO`].
    pub fn create(
        dir: &Path,
        netlist: Hash,
        header: FloorplanHeader,
    ) -> Result<FloorplanWriter, Diag> {
        std::fs::create_dir_all(dir)
            .map_err(|e| crate::column::io_err(dir, "cannot create", &e))?;
        Ok(FloorplanWriter {
            dir: dir.to_path_buf(),
            netlist,
            header,
            registry: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Starts column `name` of `len` values.
    ///
    /// # Errors
    ///
    /// [`codes::NAME`], [`codes::IO`].
    pub fn column<T: Dtype>(&self, name: &str, len: u64) -> Result<ColumnWriter<T>, Diag> {
        ColumnWriter::create(&self.dir, name, len, self.registry.clone())
    }

    /// Writes a whole column at once.
    ///
    /// # Errors
    ///
    /// As [`ColumnWriter::finish`].
    pub fn column_all<T: Dtype>(&self, name: &str, values: &[T]) -> Result<ColumnEntry, Diag> {
        crate::column::write_all(&self.dir, name, values, &self.registry)
    }

    /// Checks the columns and writes `floorplan.json`; returns its hash.
    ///
    /// # Errors
    ///
    /// [`codes::COLUMN_MISSING`], [`codes::COLUMN_DTYPE`], [`codes::COLUMN_LENGTH`],
    /// [`codes::IO`].
    pub fn finish(self) -> Result<Hash, Diag> {
        let columns = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        manifest::check_columns(&columns, FLOORPLAN_COLUMNS)?;
        let get = |n: &str| len_of(&columns, n).unwrap_or(0);
        let nodes = get("node_x");
        for n in [
            "node_y",
            "node_fixed",
            "node_orient",
            "node_box",
            "node_block",
        ] {
            expect_len(n, get(n), nodes)?;
        }
        multiple_of_4("box", get("box"))?;
        if get("box") == 0 {
            return Err(Diag::new(
                codes::COLUMN_LENGTH,
                "column `box` is empty; box 0 is the die",
            ));
        }
        let k = len_of(&columns, "pin_fix_index");
        let fix = [
            k.is_some(),
            columns.contains_key("pin_fix_dx"),
            columns.contains_key("pin_fix_dy"),
        ];
        if fix.iter().any(|p| *p) && !fix.iter().all(|p| *p) {
            return Err(Diag::new(
                codes::COLUMN_MISSING,
                "`pin_fix_index`, `pin_fix_dx` and `pin_fix_dy` come together",
            ));
        }
        if let Some(k) = k {
            expect_len("pin_fix_dx", get("pin_fix_dx"), k)?;
            expect_len("pin_fix_dy", get("pin_fix_dy"), k)?;
        }
        let nb = len_of(&columns, "blockage_cap");
        if nb.is_some() != columns.contains_key("blockage_box") {
            return Err(Diag::new(
                codes::COLUMN_MISSING,
                "`blockage_box` and `blockage_cap` come together",
            ));
        }
        if let Some(nb) = nb {
            let nb4 = nb.checked_mul(4).ok_or_else(|| {
                Diag::new(
                    codes::COUNT_RANGE,
                    format!("{nb} blockages do not fit a column"),
                )
            })?;
            expect_len("blockage_box", get("blockage_box"), nb4)?;
        }
        if let Some(r) = len_of(&columns, "rows") {
            multiple_of_4("rows", r)?;
        }
        if let Some(a) = len_of(&columns, "node_anchor") {
            expect_len("node_anchor", a, nodes)?;
        }
        if let Some(n) = len_of(&columns, "box_set_start") {
            let nboxes = get("box") / 4;
            if n < 2 || n > nboxes + 1 {
                return Err(Diag::new(
                    codes::COLUMN_LENGTH,
                    format!("column `box_set_start` has {n} values for {nboxes} boxes"),
                ));
            }
        }
        let m = FloorplanManifest {
            format: FLOORPLAN_FORMAT.to_owned(),
            version: FLOORPLAN_VERSION,
            netlist: hex(&self.netlist),
            die: self.header.die,
            rows: self.header.rows,
            blocks: self.header.blocks,
            columns,
        };
        manifest::write(&self.dir.join(FLOORPLAN_FILE), &m)
    }
}
