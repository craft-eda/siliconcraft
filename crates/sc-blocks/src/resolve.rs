//! Resolve: a constraint file, a netlist part and a base floorplan part of that netlist give the
//! columns of a new floorplan part.
//!
//! - The die and the rows are those of the base part. The block table is the file's blocks, in
//!   file order: block `b` is box set `b + 1` (its rectangles), set 0 is the die.
//! - Every node takes the box set of its innermost block (the block of its cluster, else of the
//!   nearest scope of the cluster that is a block), else set 0; ports belong to no block.
//! - A node of a block that the base part also has (same path, a bounding box of the same size,
//!   a base orientation of the mirror set) moves with it: from the base box and orientation to
//!   the new ones. The innermost such block, the node's own or an ancestor, carries it; other
//!   nodes keep their positions. A fixed node also takes the mirror in its orientation
//!   (`craft_core::geom::compose`, all eight orientations); a movable node keeps its orientation,
//!   which the rows decide.
//! - A macro whose first matching rule anchors it to the die keeps its position and orientation
//!   and is marked in `node_anchor`, in a block or not; a macro array gives its macros their
//!   places and fixes them there.
//! - The footprint of a node is its width and height, swapped in a turned orientation.
//! - The pins of every node in an orientation other than `N` get their oriented offsets in the
//!   `pin_fix_*` columns.
//! - The blockages are one per rectangle of each block with a density cap, then the file's.
//!
//! The node pass and the pin pass are parallel over fixed chunks with
//! `craft_kernel::try_map_costed`. Each chunk returns its columns, its faults in node order and its
//! integer sums, and the chunks are joined in order, so the result is the same at any thread
//! count. Every chunk result lives until the join: the output columns, the faults, and per
//! chunk 40 bytes of sums per block and 16 per macro rule, so the sums of the blocks take
//! `40 * blocks * nodes / 65536` bytes.
//! Serial parts that grow with the design: the layout of the arrays over the macros they take,
//! and the join of the chunk results (a copy of the faults and the oriented pins).

#![allow(
    clippy::many_single_char_names,
    reason = "the columns of a node: width, height, position, orientation, block"
)]

use craft_core::geom::{Orient, Rect, compose, sideways};
use sc_bundle::{
    Block, BlockKind, Floorplan, FloorplanHeader, FloorplanWriter, Hash, Netlist, kind,
    orient_code, orient_of_code,
};

use crate::arrays::{CHUNK, Placed, lay_out};
use crate::check::{Model, norm};
use crate::cover::{BlockGrid, intersect};
use crate::fit::{fits, frontier};
use crate::model::Constraints;
use crate::shape::{area, at, bbox, box_of, carry, covered, flips, shape_area};
use crate::union::{union_area, weighted_area};
use crate::{Diag, codes};

/// At most this many nodes are named one by one per code.
const NAMED: usize = 20;

/// Pins per chunk of the pin pass.
const PIN_CHUNK: usize = 1 << 18;

/// The node columns of one chunk.
#[derive(Clone, Debug, Default)]
pub struct NodeChunk {
    /// Lower-left x.
    pub x: Vec<i32>,
    /// Lower-left y.
    pub y: Vec<i32>,
    /// Orientation codes.
    pub orient: Vec<u8>,
    /// Fixed flags.
    pub fixed: Vec<u8>,
    /// Box set indices.
    pub node_box: Vec<u32>,
    /// Innermost block, `-1` none.
    pub block: Vec<i32>,
    /// 1 for a macro anchored to the die.
    pub anchor: Vec<u8>,
}

/// The utilisation of one block shape.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockUtil {
    /// The block path.
    pub path: String,
    /// The area of the movable nodes of the block and its descendants, square database units.
    pub movable_area: u128,
    /// The area of the shape.
    pub shape_area: u128,
    /// The area of the shape that fixed nodes cover, whatever their block, overlaps once.
    pub fixed_area: u128,
    /// The area of the shape taken from the movable nodes: each point once, fully under a fixed
    /// node, else with one minus the smallest cap of the blockages of the file over it.
    pub blocked_area: f64,
    /// `movable_area / (shape_area - blocked_area)`; `None` when no free area is left while
    /// movable nodes remain.
    pub utilisation: Option<f64>,
    /// The limit that applies.
    pub limit: Option<f64>,
}

/// A resolved floorplan part, before it is written.
#[derive(Clone, Debug)]
pub struct Resolved {
    /// Die, rows and block table.
    pub header: FloorplanHeader,
    /// The box table, four values per box.
    pub boxes: Vec<i32>,
    /// The box sets; empty when every set is one box.
    pub box_set_start: Vec<u32>,
    /// The node columns, by chunk of 65536 nodes.
    pub nodes: Vec<NodeChunk>,
    /// True when some node is anchored to the die (the `node_anchor` column is written).
    pub anchored: bool,
    /// The pins with oriented offsets, ascending, and the offsets.
    pub pin_fix: PinFix,
    /// The blockage boxes, four values each.
    pub blockage_box: Vec<i32>,
    /// The blockage caps.
    pub blockage_cap: Vec<f32>,
    /// The `rows` column of the base part, if it has one.
    pub rows: Vec<i32>,
    /// The utilisation of each block shape, in file order.
    pub utilisation: Vec<BlockUtil>,
    /// The notes and warnings.
    pub notes: Vec<Diag>,
}

/// How a block's nodes move: from the base box and orientation to the new ones.
#[derive(Clone, Copy, Debug)]
struct Carrier {
    from: Rect,
    from_o: Orient,
    to: Rect,
    to_o: Orient,
}

/// What one chunk of the node pass finds besides its columns.
#[derive(Default)]
struct Faults {
    outside: Vec<u32>,
    anchored_out: Vec<u32>,
    no_fit: Vec<u32>,
    range: Vec<u32>,
    /// Movable macros of the base part that an array fixes.
    array_fixed: u64,
    /// Per rule: macros it decides (arrays aside), of them fixed.
    rule: Vec<(u64, u64)>,
    /// Per level (`b + 1`, 0 the top): movable nodes whose innermost block it is.
    direct: Vec<u64>,
    /// Per block: area of the movable nodes whose innermost block it is.
    movable: Vec<u128>,
    /// Per block: the pieces of fixed footprints inside its shape.
    fixed: Vec<Vec<Rect>>,
}

/// A resolve that found errors: the first error, and every other diagnostic in order.
#[derive(Clone, Debug)]
pub struct Refused {
    /// The first error.
    pub error: Diag,
    /// The other diagnostics (errors, warnings and notes) in order.
    pub others: Vec<Diag>,
}

impl Refused {
    /// Splits a list that holds an error at its first error.
    fn of(mut d: Vec<Diag>) -> Refused {
        let at = d
            .iter()
            .position(|d| d.severity() == craft_api::diag::Severity::Error)
            .unwrap_or(0);
        let error = d.remove(at);
        Refused { error, others: d }
    }

    fn one(error: Diag) -> Refused {
        Refused {
            error,
            others: Vec::new(),
        }
    }
}

/// Resolves `c` against the netlist part `net` and the base floorplan part `base`.
///
/// # Errors
///
/// Every error of [`Model::build`] and of the node and pin passes, with the notes and warnings
/// in order; a base part of another netlist (`BND0011`); the errors of reading the node names.
pub fn resolve(c: &Constraints, net: &Netlist, base: &Floorplan) -> Result<Resolved, Refused> {
    base.check_netlist(net).map_err(Refused::one)?;
    let paths: Vec<String> = net.clusters().iter().map(|c| c.path.clone()).collect();
    let (model, mut d) = Model::build(c, &paths, base.die(), net.dbu_per_um());
    if has_errors(&d) {
        return Err(Refused::of(d));
    }
    let (own, carriers) = carriers(&model, base, &mut d);
    // The names order the macros of the arrays; they are read only for a file with arrays.
    let names = if model.arrays.is_empty() {
        None
    } else {
        net.read_node_names().map_err(Refused::one)?
    };
    let laid = lay_out(
        net,
        names.as_ref(),
        base.node_orient(),
        &model,
        &own,
        &mut d,
    );
    if has_errors(&d) {
        return Err(Refused::of(d));
    }
    let pass = Pass {
        net,
        base,
        model: &model,
        carriers: &carriers,
        laid: &laid,
        fits: frontiers(&model),
        grid: BlockGrid::new(&model),
    };
    let mut faults = Faults {
        rule: vec![(0, 0); model.rules.len()],
        direct: vec![0; model.blocks.len() + 1],
        movable: vec![0; model.blocks.len()],
        fixed: vec![Vec::new(); model.blocks.len()],
        ..Faults::default()
    };
    let mut nodes = Vec::new();
    for (cols, f) in pass.run() {
        nodes.push(cols);
        join(&mut faults, f);
    }
    report_nodes(&mut d, &faults, &model, net, &nodes);
    let (pin_fix, bad_pins) = pin_pass(net, &nodes);
    named(&mut d, &codes::PIN_RANGE, &bad_pins, |p| {
        format!(
            "pin {p} (node {}) leaves the 32-bit range in the orientation of its node",
            net.pin_node()[p as usize]
        )
    });
    let utilisation = utilisation(c, &model, &faults, &mut d);
    if has_errors(&d) {
        return Err(Refused::of(d));
    }
    notes(&mut d, &faults, &model, base);
    let (boxes, box_set_start) = box_table(&model);
    let (blockage_box, blockage_cap) = blockages(&model, &file_blockages(c, &model));
    Ok(Resolved {
        header: FloorplanHeader {
            die: base.die(),
            rows: base.rows().copied(),
            blocks: block_table(&model),
        },
        boxes,
        box_set_start,
        anchored: nodes.iter().any(|c| c.anchor.contains(&1)),
        nodes,
        pin_fix,
        blockage_box,
        blockage_cap,
        rows: base.row_boxes().to_vec(),
        utilisation,
        notes: d,
    })
}

/// The folder of a part from the path of its manifest, which must have the file name `name`
/// (`netlist.json` or `floorplan.json`), so the file the key of a step covers is the file read.
///
/// # Errors
///
/// `BLK0053` for another file name or a folder.
pub fn part_folder<'a>(
    manifest: &'a std::path::Path,
    name: &str,
) -> Result<&'a std::path::Path, Diag> {
    let named = manifest.file_name().is_some_and(|n| n == name) && !manifest.is_dir();
    if !named {
        let expected = if manifest.is_dir() {
            manifest.join(name)
        } else {
            manifest.with_file_name(name)
        };
        return Err(Diag::new(
            codes::MANIFEST_NAME,
            format!(
                "{} is not the manifest of a part; give {}",
                manifest.display(),
                expected.display()
            ),
        ));
    }
    Ok(match manifest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => std::path::Path::new("."),
    })
}

/// Refuses an output folder `out` that is the folder `base` of the base floorplan part, which
/// the new part would overwrite while it is read.
///
/// # Errors
///
/// `BLK0052`.
pub fn check_out(out: &std::path::Path, base: &std::path::Path) -> Result<(), Diag> {
    let canon = |p: &std::path::Path| {
        std::fs::canonicalize(p)
            .or_else(|_| std::path::absolute(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    if canon(out) == canon(base) {
        return Err(Diag::new(
            codes::OUT_IS_BASE,
            format!(
                "the output folder {} is the folder of the base floorplan part",
                out.display()
            ),
        ));
    }
    Ok(())
}

/// What fits inside each block shape, computed once per distinct shape (the rectangles moved to
/// the origin).
fn frontiers(model: &Model) -> Vec<Vec<(i64, i64)>> {
    let mut by_shape: std::collections::BTreeMap<Vec<[i64; 4]>, Vec<(i64, i64)>> =
        std::collections::BTreeMap::new();
    model
        .blocks
        .iter()
        .map(|b| {
            let (ox, oy) = (i64::from(b.bbox.lo.x), i64::from(b.bbox.lo.y));
            let key: Vec<[i64; 4]> = b
                .rects
                .iter()
                .map(|r| {
                    [
                        i64::from(r.lo.x) - ox,
                        i64::from(r.lo.y) - oy,
                        i64::from(r.hi.x) - ox,
                        i64::from(r.hi.y) - oy,
                    ]
                })
                .collect();
            by_shape
                .entry(key)
                .or_insert_with(|| frontier(&b.rects))
                .clone()
        })
        .collect()
}

/// True when a list holds an error.
#[must_use]
pub fn has_errors(d: &[Diag]) -> bool {
    d.iter()
        .any(|d| d.severity() == craft_api::diag::Severity::Error)
}

/// The footprint of a `w` by `h` node at `(x, y)` in orientation `o`: width and height swap in
/// a turned orientation. `None` when it leaves the 32-bit range.
fn footprint(x: i32, y: i32, w: i32, h: i32, o: Orient) -> Option<Rect> {
    if sideways(o) {
        at(x, y, h, w)
    } else {
        at(x, y, w, h)
    }
}

/// The base orientation of each block that the base part carries by itself, and the carrier
/// of each block: the move of the innermost block, itself or an ancestor, that the base part
/// has with a bounding box of the same size and a base orientation of the mirror set.
fn carriers(
    model: &Model,
    base: &Floorplan,
    d: &mut Vec<Diag>,
) -> (Vec<Option<Orient>>, Vec<Option<Carrier>>) {
    let by_path: std::collections::BTreeMap<&str, &Block> =
        base.blocks().iter().map(|b| (norm(&b.path), b)).collect();
    let mut not = Vec::new();
    let own: Vec<Option<Carrier>> = model
        .blocks
        .iter()
        .map(|b| {
            let bb = by_path.get(b.path.as_str())?;
            let from: Vec<Rect> = bb
                .boxes
                .iter()
                .filter_map(|q| crate::shape::rect_of(*q))
                .collect();
            let reason = match bbox(&from) {
                None => Some("no box with area"),
                Some(_) if flips(bb.orient).is_none() => Some("a turned orientation"),
                Some(f) if f.width() != b.bbox.width() || f.height() != b.bbox.height() => {
                    Some("another size")
                }
                Some(_) => None,
            };
            if let Some(r) = reason {
                not.push(format!("{} ({r})", b.path));
                return None;
            }
            Some(Carrier {
                from: bbox(&from)?,
                from_o: bb.orient,
                to: b.bbox,
                to_o: b.orient,
            })
        })
        .collect();
    if !not.is_empty() {
        d.push(Diag::new(
            codes::NOT_CARRIED,
            format!(
                "{} blocks of the base part do not carry their nodes, which keep their positions: {}",
                not.len(),
                not.join(", ")
            ),
        ));
    }
    let carriers = (0..model.blocks.len())
        .map(|i| {
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            std::iter::once(i)
                .chain(model.ancestors(i))
                .find_map(|j| own[j as usize])
        })
        .collect();
    (own.iter().map(|c| c.map(|c| c.from_o)).collect(), carriers)
}

type ChunkOut = (NodeChunk, Faults);

/// What the node pass reads.
struct Pass<'a> {
    net: &'a Netlist,
    base: &'a Floorplan,
    model: &'a Model,
    carriers: &'a [Option<Carrier>],
    laid: &'a [Placed],
    /// What fits inside each block shape.
    fits: Vec<Vec<(i64, i64)>>,
    grid: BlockGrid,
}

impl Pass<'_> {
    /// The node pass, parallel over chunks in node order.
    fn run(&self) -> Vec<ChunkOut> {
        let n = self.net.nodes();
        let ranges: Vec<(usize, usize)> = (0..n)
            .step_by(CHUNK)
            .map(|lo| (lo, (lo + CHUNK).min(n)))
            .collect();
        craft_kernel::try_map_costed(
            &ranges,
            |&(lo, hi)| (hi - lo) as u64,
            |_, &(lo, hi)| Ok(self.chunk(lo, hi)),
        )
        .unwrap_or_default()
    }

    fn chunk(&self, lo: usize, hi: usize) -> ChunkOut {
        let (base, model) = (self.base, self.model);
        let len = hi - lo;
        let nb = model.blocks.len();
        let mut c = NodeChunk {
            x: base.node_x()[lo..hi].to_vec(),
            y: base.node_y()[lo..hi].to_vec(),
            orient: base.node_orient()[lo..hi].to_vec(),
            fixed: base.node_fixed()[lo..hi].to_vec(),
            node_box: vec![0; len],
            block: vec![-1; len],
            anchor: vec![0; len],
        };
        let mut f = Faults {
            rule: vec![(0, 0); model.rules.len()],
            direct: vec![0; nb + 1],
            movable: vec![0; nb],
            fixed: vec![Vec::new(); nb],
            ..Faults::default()
        };
        let first = self.laid.partition_point(|p| (p.node as usize) < lo);
        let mut next_laid = self.laid[first..].iter().peekable();
        for i in lo..hi {
            let id = u32::try_from(i).unwrap_or(u32::MAX);
            let laid = next_laid.next_if(|p| p.node == id);
            self.node(&mut c, &mut f, i - lo, i, laid);
        }
        (c, f)
    }

    /// Node `i`, row `j` of its chunk.
    fn node(&self, c: &mut NodeChunk, f: &mut Faults, j: usize, i: usize, laid: Option<&Placed>) {
        let net = self.net;
        let (knd, cl) = (net.node_kind()[i], net.node_cluster()[i]);
        let (w, h) = (net.node_w()[i], net.node_h()[i]);
        let id = u32::try_from(i).unwrap_or(u32::MAX);
        let b = if knd == kind::PORT {
            -1
        } else {
            self.model.block_of(cl)
        };
        let bu = usize::try_from(b).ok();
        c.block[j] = b;
        c.node_box[j] = bu.map_or(0, |b| u32::try_from(b + 1).unwrap_or(0));
        if let Some(p) = laid {
            c.x[j] = p.x;
            c.y[j] = p.y;
            c.orient[j] = orient_code(p.orient);
            c.anchor[j] = u8::from(p.die);
            f.array_fixed += u64::from(c.fixed[j] == 0);
            c.fixed[j] = 1;
        } else {
            if knd == kind::MACRO
                && let Some(r) = self.model.rule_of(cl)
            {
                f.rule[r].0 += 1;
                f.rule[r].1 += u64::from(c.fixed[j] != 0);
            }
            if knd == kind::MACRO && self.model.die_anchored(cl) {
                c.anchor[j] = 1;
                let o = orient_of_code(c.orient[j]).unwrap_or(Orient::N);
                if let (Some(b), Some(r)) = (bu, footprint(c.x[j], c.y[j], w, h, o))
                    && !covered(&r, &self.model.blocks[b].rects)
                {
                    f.anchored_out.push(id);
                }
            } else if let Some(b) = bu {
                self.carry_node(c, f, (i, j, b));
            }
        }
        let o = orient_of_code(c.orient[j]).unwrap_or(Orient::N);
        let Some(r) = footprint(c.x[j], c.y[j], w, h, o) else {
            f.range.push(id);
            return;
        };
        if c.fixed[j] == 0 {
            if knd != kind::PORT {
                f.direct[bu.map_or(0, |b| b + 1)] += 1;
                if let Some(b) = bu {
                    f.movable[b] += area(&r);
                    if !fits(&self.fits[b], r.width(), r.height()) {
                        f.no_fit.push(id);
                    }
                }
            }
        } else if area(&r) > 0 {
            self.grid.clip(self.model, &r, &mut f.fixed);
        }
    }

    /// Moves node `i` (row `j`) of block `b` with its carrier; a fixed node also takes the
    /// mirror and must lie in its block.
    fn carry_node(&self, c: &mut NodeChunk, f: &mut Faults, (i, j, b): (usize, usize, usize)) {
        let id = u32::try_from(i).unwrap_or(u32::MAX);
        let o0 = orient_of_code(c.orient[j]).unwrap_or(Orient::N);
        let Some(r) = footprint(
            c.x[j],
            c.y[j],
            self.net.node_w()[i],
            self.net.node_h()[i],
            o0,
        ) else {
            // Reported once, by the check of the footprint after the move.
            return;
        };
        let fixed = c.fixed[j] != 0;
        let mut placed = r;
        if let Some(t) = self.carriers[b] {
            let Some(q) = carry(r, t.from, t.from_o, t.to, t.to_o) else {
                f.range.push(id);
                return;
            };
            placed = q;
            c.x[j] = q.lo.x;
            c.y[j] = q.lo.y;
            if fixed {
                c.orient[j] = orient_code(compose(o0, compose(t.from_o, t.to_o)));
            }
        }
        if fixed && !covered(&placed, &self.model.blocks[b].rects) {
            f.outside.push(id);
        }
    }
}

fn join(into: &mut Faults, f: Faults) {
    into.outside.extend(f.outside);
    into.anchored_out.extend(f.anchored_out);
    into.no_fit.extend(f.no_fit);
    into.range.extend(f.range);
    into.array_fixed += f.array_fixed;
    for (a, b) in into.rule.iter_mut().zip(f.rule) {
        a.0 += b.0;
        a.1 += b.1;
    }
    for (a, b) in into.direct.iter_mut().zip(f.direct) {
        *a += b;
    }
    for (a, b) in into.movable.iter_mut().zip(f.movable) {
        *a += b;
    }
    for (a, b) in into.fixed.iter_mut().zip(f.fixed) {
        a.extend(b);
    }
}

/// The value of node `i` of a chunked column.
fn at_node<T: Copy>(nodes: &[NodeChunk], i: u32, col: impl Fn(&NodeChunk) -> &[T]) -> T {
    let i = i as usize;
    col(&nodes[i / CHUNK])[i % CHUNK]
}

fn named(
    d: &mut Vec<Diag>,
    code: &craft_api::diag::Code,
    items: &[u32],
    msg: impl Fn(u32) -> String,
) {
    for &i in items.iter().take(NAMED) {
        d.push(Diag::new(code.clone(), msg(i)));
    }
    if items.len() > NAMED {
        d.push(Diag::new(
            code.clone(),
            format!("{} more as above", items.len() - NAMED),
        ));
    }
}

/// The footprint of node `i` in the new part, for a message.
fn node_box(nodes: &[NodeChunk], net: &Netlist, i: u32) -> String {
    let (x, y) = (at_node(nodes, i, |c| &c.x), at_node(nodes, i, |c| &c.y));
    let o = orient_of_code(at_node(nodes, i, |c| &c.orient)).unwrap_or(Orient::N);
    let (w, h) = (net.node_w()[i as usize], net.node_h()[i as usize]);
    let (w, h) = if sideways(o) { (h, w) } else { (w, h) };
    format!(
        "[{x}, {y}, {}, {}]",
        i64::from(x) + i64::from(w),
        i64::from(y) + i64::from(h)
    )
}

/// The errors of the node pass, by code, the nodes in order.
fn report_nodes(d: &mut Vec<Diag>, f: &Faults, model: &Model, net: &Netlist, nodes: &[NodeChunk]) {
    let path_of = |i: u32| {
        let b = at_node(nodes, i, |c| &c.block);
        usize::try_from(b).map_or("", |b| model.blocks[b].path.as_str())
    };
    named(d, &codes::MOVE_RANGE, &f.range, |i| {
        format!(
            "node {i} leaves the 32-bit range when it moves with block {}",
            path_of(i)
        )
    });
    named(d, &codes::FIXED_OUTSIDE, &f.outside, |i| {
        format!(
            "fixed node {i} at {} is not inside its block {}",
            node_box(nodes, net, i),
            path_of(i)
        )
    });
    per_block(
        d,
        &codes::ANCHORED_OUTSIDE,
        &f.anchored_out,
        nodes,
        model,
        |i, count| {
            format!("{count} macros anchored to the die lie outside its shape (first: node {i})")
        },
    );
    per_block(d, &codes::NO_FIT, &f.no_fit, nodes, model, |i, count| {
        format!(
            "{count} movable nodes fit nowhere inside its shape (first: node {i}, footprint {})",
            node_box(nodes, net, i)
        )
    });
}

/// One diagnostic per block of the nodes `list`, with the count and the first node.
fn per_block(
    d: &mut Vec<Diag>,
    code: &craft_api::diag::Code,
    list: &[u32],
    nodes: &[NodeChunk],
    model: &Model,
    msg: impl Fn(u32, u64) -> String,
) {
    let mut by: std::collections::BTreeMap<i32, (u64, u32)> = std::collections::BTreeMap::new();
    for &i in list {
        by.entry(at_node(nodes, i, |c| &c.block))
            .or_insert((0, i))
            .0 += 1;
    }
    for (b, (count, first)) in by {
        let path = usize::try_from(b).map_or("", |b| model.blocks[b].path.as_str());
        d.push(Diag::new(
            code.clone(),
            format!("block {path}: {}", msg(first, count)),
        ));
    }
}

/// The blockages of the file in database units, with their caps.
fn file_blockages(c: &Constraints, model: &Model) -> Vec<(Rect, f64)> {
    c.blockage
        .iter()
        .zip(&model.blockages)
        .filter_map(|(b, r)| r.map(|r| (r, b.density_cap)))
        .collect()
}

/// The utilisation of each block shape, the note with all of them and an error per block above
/// its limit.
#[allow(clippy::cast_precision_loss, reason = "a ratio of areas, reported")]
fn utilisation(c: &Constraints, model: &Model, f: &Faults, d: &mut Vec<Diag>) -> Vec<BlockUtil> {
    let mut below = f.movable.clone();
    for (b, &a) in f.movable.iter().enumerate() {
        for p in model.ancestors(u32::try_from(b).unwrap_or(u32::MAX)) {
            below[p as usize] += a;
        }
    }
    let blk = file_blockages(c, model);
    let order: Vec<usize> = (0..model.blocks.len()).collect();
    // Per block, in parallel: the pieces of fixed footprints (weight 1) and of the blockages of
    // the file (weight one minus the cap) inside its shape, each point counted once with its
    // strongest claim. The work of a block is its pieces times their logarithm.
    let out: Vec<BlockUtil> = craft_kernel::try_map_costed(
        &order,
        |&i| f.fixed[i].len() as u64,
        |_, &i| {
            let b = &model.blocks[i];
            let shape = shape_area(&b.rects);
            let fixed = union_area(&f.fixed[i]).min(shape);
            let mut items: Vec<(Rect, f64)> = f.fixed[i].iter().map(|r| (*r, 1.0)).collect();
            for (r, cap) in &blk {
                items.extend(
                    b.rects
                        .iter()
                        .filter_map(|q| intersect(q, r))
                        .map(|p| (p, 1.0 - cap)),
                );
            }
            // An empty sum is -0.0; written figures carry no negative zero.
            let blocked = weighted_area(&items).min(shape as f64) + 0.0;
            let free = shape as f64 - blocked;
            Ok(BlockUtil {
                path: b.path.clone(),
                movable_area: below[i],
                shape_area: shape,
                fixed_area: fixed,
                blocked_area: blocked,
                utilisation: if free > 0.0 {
                    Some(below[i] as f64 / free)
                } else {
                    (below[i] == 0).then_some(0.0)
                },
                limit: b.limit,
            })
        },
    )
    .unwrap_or_default();
    let show = |u: &BlockUtil| {
        u.utilisation
            .map_or("unbounded".to_owned(), |v| format!("{v:.4}"))
    };
    let list: Vec<String> = out
        .iter()
        .map(|u| match u.limit {
            Some(l) => format!("{} {} (limit {l})", u.path, show(u)),
            None => format!("{} {}", u.path, show(u)),
        })
        .collect();
    d.push(Diag::new(
        codes::UTILISATION,
        format!(
            "utilisation of {} block shapes: {}",
            out.len(),
            list.join(", ")
        ),
    ));
    for u in &out {
        if let Some(l) = u.limit
            && u.utilisation.is_none_or(|v| v > l)
        {
            d.push(Diag::new(
                codes::UTIL_OVER,
                format!(
                    "block {}: utilisation {} is above its limit {l} (movable area {}, shape area {}, fixed area {}, blocked area {})",
                    u.path,
                    show(u),
                    u.movable_area,
                    u.shape_area,
                    u.fixed_area,
                    u.blocked_area
                ),
            ));
        }
    }
    out
}

/// The notes and warnings of a resolve that succeeds.
fn notes(d: &mut Vec<Diag>, f: &Faults, model: &Model, base: &Floorplan) {
    for (i, (r, (m, fx))) in model.rules.iter().zip(&f.rule).enumerate() {
        d.push(Diag::new(
            codes::RULE_MATCHED,
            format!(
                "macro_rule[{i}] (path {}, anchor {}) decides {m} macros outside the macro arrays, {fx} of them fixed",
                if norm(&r.path).is_empty() {
                    "every macro"
                } else {
                    norm(&r.path)
                },
                match r.anchor {
                    crate::model::Anchor::Block => "block",
                    crate::model::Anchor::Die => "die",
                }
            ),
        ));
    }
    for b in &model.blocks {
        if b.kind != BlockKind::Hard {
            continue;
        }
        let level = b.parent.map_or(0, |p| p as usize + 1);
        let loose = f.direct[level];
        if loose > 0 {
            let lp = b
                .parent
                .map_or("the top", |p| model.blocks[p as usize].path.as_str());
            d.push(Diag::new(
                codes::HARD_LEAK,
                format!(
                    "hard block {}: {loose} movable nodes of {lp} belong to no block and are not kept out of it",
                    b.path
                ),
            ));
        }
    }
    if f.array_fixed > 0 {
        d.push(Diag::new(
            codes::ARRAY_FIXED,
            format!(
                "{} macros that were movable in the base part are fixed at the places of their macro arrays",
                f.array_fixed
            ),
        ));
    }
    let nb = base.blockage_cap().len();
    if nb > 0 {
        d.push(Diag::new(
            codes::BLOCKAGES_REPLACED,
            format!("the {nb} blockages of the base part are replaced by those of the file and the block density caps"),
        ));
    }
    let np = base.pin_fix_index().len();
    if np > 0 {
        d.push(Diag::new(
            codes::PIN_FIX_REPLACED,
            format!("the {np} oriented pin offsets of the base part are replaced by those of the new orientations"),
        ));
    }
    let na = base.node_anchor().iter().filter(|&&a| a != 0).count();
    if !base.node_anchor().is_empty() {
        d.push(Diag::new(
            codes::ANCHOR_REPLACED,
            format!("the anchor flags of the base part ({na} nodes anchored) are replaced by those of the file"),
        ));
    }
    let file: std::collections::BTreeSet<&str> =
        model.blocks.iter().map(|b| b.path.as_str()).collect();
    let dropped: Vec<&str> = base
        .blocks()
        .iter()
        .map(|b| norm(&b.path))
        .filter(|p| !file.contains(p))
        .collect();
    if let Some(first) = dropped.first() {
        d.push(Diag::new(
            codes::BLOCKS_DROPPED,
            format!(
                "{} blocks of the base part are not in the file and are not in the new part (first: {first})",
                dropped.len()
            ),
        ));
    }
}

/// The oriented pin offsets of every node not in `N`, parallel over chunks of pins, and the
/// pins whose offset leaves the 32-bit range.
fn pin_pass(net: &Netlist, nodes: &[NodeChunk]) -> (PinFix, Vec<u32>) {
    let pins = net.pins();
    let ranges: Vec<(usize, usize)> = (0..pins)
        .step_by(PIN_CHUNK)
        .map(|lo| (lo, (lo + PIN_CHUNK).min(pins)))
        .collect();
    let parts = craft_kernel::try_map_costed(
        &ranges,
        |&(lo, hi)| (hi - lo) as u64,
        |_, &(lo, hi)| Ok(pin_chunk(net, nodes, lo, hi)),
    )
    .unwrap_or_default();
    let mut out = (Vec::new(), Vec::new(), Vec::new());
    let mut bad = Vec::new();
    for (p, x, y, b) in parts {
        out.0.extend(p);
        out.1.extend(x);
        out.2.extend(y);
        bad.extend(b);
    }
    (out, bad)
}

/// The pins with oriented offsets and their offsets.
pub type PinFix = (Vec<u64>, Vec<i32>, Vec<i32>);

/// The oriented offsets of the pins `lo..hi` and the pins out of range.
type PinChunk = (Vec<u64>, Vec<i32>, Vec<i32>, Vec<u32>);

fn pin_chunk(net: &Netlist, nodes: &[NodeChunk], lo: usize, hi: usize) -> PinChunk {
    let (pn, ndx, ndy) = (net.pin_node(), net.pin_dx(), net.pin_dy());
    let mut v: PinChunk = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for p in lo..hi {
        let node = pn[p];
        let o = orient_of_code(at_node(nodes, node, |c| &c.orient)).unwrap_or(Orient::N);
        if o == Orient::N {
            continue;
        }
        let nu = node as usize;
        let size = [net.node_w()[nu], net.node_h()[nu]];
        let off = ndx[p]
            .checked_mul(2)
            .zip(ndy[p].checked_mul(2))
            .map(|(x2, y2)| craft_core::geom::oriented2([x2, y2], size, o))
            .and_then(|q| Some((i32::try_from(q[0] / 2).ok()?, i32::try_from(q[1] / 2).ok()?)));
        match off {
            Some((ox, oy)) => {
                v.0.push(p as u64);
                v.1.push(ox);
                v.2.push(oy);
            }
            None => v.3.push(u32::try_from(p).unwrap_or(u32::MAX)),
        }
    }
    v
}

/// The box table: set 0 the die, set `b + 1` the rectangles of block `b`; the starts only when
/// a set has more than one box.
fn box_table(model: &Model) -> (Vec<i32>, Vec<u32>) {
    let mut boxes = box_of(model.die).to_vec();
    let mut starts = vec![0u32, 1];
    for b in &model.blocks {
        for r in &b.rects {
            boxes.extend(box_of(*r));
        }
        starts.push(u32::try_from(boxes.len() / 4).unwrap_or(u32::MAX));
    }
    if model.blocks.iter().all(|b| b.rects.len() == 1) {
        starts.clear();
    }
    (boxes, starts)
}

/// One blockage per rectangle of a block with a density cap, then those of the file.
#[allow(clippy::cast_possible_truncation, reason = "caps from 0 to 1 as f32")]
fn blockages(model: &Model, file: &[(Rect, f64)]) -> (Vec<i32>, Vec<f32>) {
    let (mut boxes, mut caps) = (Vec::new(), Vec::new());
    for b in &model.blocks {
        if let Some(cap) = b.density_cap {
            for r in &b.rects {
                boxes.extend(box_of(*r));
                caps.push(cap as f32);
            }
        }
    }
    for (r, cap) in file {
        boxes.extend(box_of(*r));
        caps.push(*cap as f32);
    }
    (boxes, caps)
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a density cap from 0 to 1 as f32"
)]
fn block_table(model: &Model) -> Vec<Block> {
    model
        .blocks
        .iter()
        .enumerate()
        .map(|(i, b)| Block {
            id: u32::try_from(i).unwrap_or(u32::MAX),
            path: b.path.clone(),
            parent: b.parent,
            master: b.master.map(|m| model.masters[m as usize].clone()),
            orient: b.orient,
            boxes: b.rects.iter().map(|r| box_of(*r)).collect(),
            kind: b.kind,
            density_cap: b.density_cap.map(|c| c as f32),
            routing: b.routing,
        })
        .collect()
}

impl Resolved {
    /// Writes the floorplan part into `dir` for the netlist part with manifest hash `netlist`;
    /// returns the hash of its manifest. The node columns are streamed chunk by chunk.
    ///
    /// # Errors
    ///
    /// The codes of the writer of `sc-bundle`.
    pub fn write(&self, dir: &std::path::Path, netlist: Hash) -> Result<Hash, Diag> {
        let w = FloorplanWriter::create(dir, netlist, self.header.clone())?;
        let n: u64 = self.nodes.iter().map(|c| c.x.len() as u64).sum();
        stream(&w, "node_x", n, &self.nodes, |c| &c.x)?;
        stream(&w, "node_y", n, &self.nodes, |c| &c.y)?;
        stream(&w, "node_orient", n, &self.nodes, |c| &c.orient)?;
        stream(&w, "node_fixed", n, &self.nodes, |c| &c.fixed)?;
        stream(&w, "node_box", n, &self.nodes, |c| &c.node_box)?;
        stream(&w, "node_block", n, &self.nodes, |c| &c.block)?;
        if self.anchored {
            stream(&w, "node_anchor", n, &self.nodes, |c| &c.anchor)?;
        }
        w.column_all("box", &self.boxes)?;
        if !self.box_set_start.is_empty() {
            w.column_all("box_set_start", &self.box_set_start)?;
        }
        if !self.pin_fix.0.is_empty() {
            w.column_all("pin_fix_index", &self.pin_fix.0)?;
            w.column_all("pin_fix_dx", &self.pin_fix.1)?;
            w.column_all("pin_fix_dy", &self.pin_fix.2)?;
        }
        if !self.blockage_cap.is_empty() {
            w.column_all("blockage_box", &self.blockage_box)?;
            w.column_all("blockage_cap", &self.blockage_cap)?;
        }
        if !self.rows.is_empty() {
            w.column_all("rows", &self.rows)?;
        }
        w.finish()
    }
}

fn stream<T: sc_bundle::Dtype>(
    w: &FloorplanWriter,
    name: &str,
    n: u64,
    nodes: &[NodeChunk],
    col: impl Fn(&NodeChunk) -> &Vec<T>,
) -> Result<(), Diag> {
    let mut c = w.column::<T>(name, n)?;
    for ch in nodes {
        c.extend(col(ch))?;
    }
    c.finish().map(|_| ())
}
