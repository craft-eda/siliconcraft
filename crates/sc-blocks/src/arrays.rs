//! Macro arrays: the macros an array takes (a macro that two arrays match goes to the first),
//! checked against the places of its islands, and the position and orientation of each.
//!
//! The macros fill the places in the order of their names when the netlist part carries node
//! names (byte order, ties by node), else in node order; the layout note names the first and the
//! last macro of each island. An island steps evenly (`pitch_um`, or `channel_um` plus the macro
//! size) or by the given offsets (`xs_um`, `ys_um`); offsets are computed per place, so nothing
//! is sized by `rows` or `cols`.
//!
//! The orientation of a macro without an island `orient` is its orientation relative to its
//! block in the base part: its base orientation with the base block's mirror undone (the
//! block's own carrier), or with the new block's mirror undone when the base part does not
//! carry the block, so the macro keeps its orientation in die coordinates. A place must lie in
//! the array's block and in the macro's own block (a block below it, when there is one).
//!
//! The macros are found by one pass over the nodes, parallel over chunks; the layout of the
//! places is serial over the arrays and grows with the macros they take.

#![allow(
    clippy::many_single_char_names,
    reason = "the columns of a node: width, height, position, orientation, block"
)]

use craft_core::geom::{Orient, Point, compose};
use sc_bundle::{Netlist, NodeNames, kind, orient_of_code};

use crate::check::{MBlock, Model};
use crate::dbu::{Island, MacroArray};
use crate::model::{Anchor, ArrayMirror, Corner};
use crate::shape::{at, covered, flips, inside};
use crate::{Diag, codes};

/// Nodes per chunk of the pass over the nodes.
pub(crate) const CHUNK: usize = 1 << 16;

/// The place an array gives a macro.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    /// The node.
    pub node: u32,
    /// Lower-left x.
    pub x: i32,
    /// Lower-left y.
    pub y: i32,
    /// The orientation.
    pub orient: Orient,
    /// True when the array is anchored to the die.
    pub die: bool,
}

/// True when array `a` takes a macro of `w` by `h` in the cluster at `path`.
fn takes(a: &MacroArray, path: &str, w: i32, h: i32) -> bool {
    craft_core::hier_name::below(crate::check::norm(&a.path), crate::check::norm(path)).is_some()
        && a.size.is_none_or(|s| s == [w, h])
}

/// The base orientation of each block the base part carries by itself (its own carrier), `None`
/// for one it does not carry.
pub(crate) type OwnOrient = [Option<Orient>];

/// The places of every macro an array lays out, sorted by node; the errors and the notes go
/// to `d`.
pub(crate) fn lay_out(
    net: &Netlist,
    names: Option<&NodeNames>,
    base_orient: &[u8],
    model: &Model,
    own: &OwnOrient,
    d: &mut Vec<Diag>,
) -> Vec<Placed> {
    if model.arrays.is_empty() {
        return Vec::new();
    }
    let per_array = taken(net, names, model);
    let mut out = Vec::new();
    for (ai, ((b, a), nodes)) in model.arrays.iter().zip(&per_array).enumerate() {
        let ctx = ArrayCtx {
            net,
            names,
            base_orient,
            model,
            own,
        };
        if let Some(laid) = lay_array(&ctx, ai, (*b, a), nodes, d) {
            out.extend(laid);
        }
    }
    out.sort_unstable_by_key(|p| p.node);
    out
}

/// The macros each array takes, in fill order: by name when the part carries names, else by node.
fn taken(net: &Netlist, names: Option<&NodeNames>, model: &Model) -> Vec<Vec<u32>> {
    let n = net.nodes();
    let ranges: Vec<(usize, usize)> = (0..n)
        .step_by(CHUNK)
        .map(|lo| (lo, (lo + CHUNK).min(n)))
        .collect();
    let (wid, hei, knd, cl) = (
        net.node_w(),
        net.node_h(),
        net.node_kind(),
        net.node_cluster(),
    );
    let clusters = net.clusters();
    let found: Vec<Vec<(u32, u32)>> = craft_kernel::try_map_costed(
        &ranges,
        |&(lo, hi)| (hi - lo) as u64,
        |_, &(lo, hi)| {
            let mut v = Vec::new();
            for i in lo..hi {
                if knd[i] != kind::MACRO {
                    continue;
                }
                let Some(c) = usize::try_from(cl[i]).ok().and_then(|c| clusters.get(c)) else {
                    continue;
                };
                if let Some(a) = model
                    .arrays
                    .iter()
                    .position(|(_, a)| takes(a, &c.path, wid[i], hei[i]))
                {
                    v.push((
                        u32::try_from(a).unwrap_or(u32::MAX),
                        u32::try_from(i).unwrap_or(u32::MAX),
                    ));
                }
            }
            Ok(v)
        },
    )
    .unwrap_or_default();
    let mut per_array: Vec<Vec<u32>> = vec![Vec::new(); model.arrays.len()];
    for (a, node) in found.into_iter().flatten() {
        per_array[a as usize].push(node);
    }
    if let Some(nm) = names {
        for v in &mut per_array {
            v.sort_by(|&p, &q| nm.get(p as usize).cmp(&nm.get(q as usize)).then(p.cmp(&q)));
        }
    }
    per_array
}

/// The name of a node for a message: its name in the part, else `node <i>`.
fn label(names: Option<&NodeNames>, node: u32) -> String {
    names.and_then(|n| n.get(node as usize)).map_or_else(
        || format!("node {node}"),
        |b| crate::file::clip(&String::from_utf8_lossy(b)),
    )
}

/// What the layout of every array reads.
struct ArrayCtx<'a> {
    net: &'a Netlist,
    names: Option<&'a NodeNames>,
    base_orient: &'a [u8],
    model: &'a Model,
    own: &'a OwnOrient,
}

/// The places of the macros `nodes` of array `ai` (on block `b`), or `None` after an error,
/// which goes to `d`, as does the note of a layout that succeeds.
fn lay_array(
    ctx: &ArrayCtx<'_>,
    ai: usize,
    (b, a): (u32, &MacroArray),
    nodes: &[u32],
    d: &mut Vec<Diag>,
) -> Option<Vec<Placed>> {
    let what = format!("macro_array[{ai}] (block {})", crate::file::clip(&a.block));
    let size = macro_size(ctx, a, nodes, &what, d)?;
    let block = &ctx.model.blocks[b as usize];
    // The mirror that the base orientation of a macro is relative to.
    let frame = match a.anchor {
        Anchor::Block => ctx.own[b as usize].unwrap_or(block.orient),
        Anchor::Die => Orient::N,
    };
    let mut it = nodes.iter();
    let mut laid = Vec::with_capacity(nodes.len());
    let mut spans = Vec::with_capacity(a.island.len());
    for (k, is) in a.island.iter().enumerate() {
        let place = format!("{what} island {k}");
        if let Some(g) = small_step(is, size) {
            d.push(Diag::new(
                codes::ARRAY_STEP,
                format!(
                    "{place}: a step of {g} is below the macro size {} x {}",
                    size.0, size.1
                ),
            ));
            return None;
        }
        let count = is
            .count
            .map_or(u64::from(is.rows) * u64::from(is.cols), u64::from);
        let start = laid.len();
        for j in 0..count {
            let &node = it.next()?;
            let base = orient_of_code(ctx.base_orient[node as usize]).unwrap_or(Orient::N);
            let isl = IslandAt {
                is,
                anchor: a.anchor,
                block,
                model: ctx.model,
                size,
                place: &place,
                names: ctx.names,
            };
            let rel = compose(base, frame);
            let own = own_block(ctx, node);
            laid.push(lay_place(&isl, j, node, rel, own, d)?);
        }
        if let (Some(f), Some(l)) = (laid.get(start), laid.last()) {
            spans.push(format!(
                "island {k} {} to {}",
                label(ctx.names, f.node),
                label(ctx.names, l.node)
            ));
        }
    }
    d.push(Diag::new(
        codes::ARRAY_LAID,
        format!(
            "{what} laid out {} macros, anchor {}: {}",
            laid.len(),
            if a.anchor == Anchor::Die {
                "die"
            } else {
                "block"
            },
            spans.join(", ")
        ),
    ));
    Some(laid)
}

/// The width and height of the macros of an array, or `None` when their number differs from the
/// places of its islands or their sizes differ, which goes to `d`.
fn macro_size(
    ctx: &ArrayCtx<'_>,
    a: &MacroArray,
    nodes: &[u32],
    what: &str,
    d: &mut Vec<Diag>,
) -> Option<(i32, i32)> {
    let (wid, hei) = (ctx.net.node_w(), ctx.net.node_h());
    let places: u64 = a
        .island
        .iter()
        .map(|is| {
            is.count
                .map_or(u64::from(is.rows) * u64::from(is.cols), u64::from)
        })
        .sum();
    if places != nodes.len() as u64 {
        d.push(Diag::new(
            codes::ARRAY_COUNT,
            format!(
                "{what} has {places} places for {} macros under {}",
                nodes.len(),
                crate::file::clip(&a.path)
            ),
        ));
        return None;
    }
    let &first = nodes.first()?;
    let size = (wid[first as usize], hei[first as usize]);
    if let Some(&o) = nodes
        .iter()
        .find(|&&i| (wid[i as usize], hei[i as usize]) != size)
    {
        d.push(Diag::new(
            codes::ARRAY_SIZES,
            format!(
                "{what}: {} is {} x {}, {} is {} x {}",
                label(ctx.names, first),
                size.0,
                size.1,
                label(ctx.names, o),
                wid[o as usize],
                hei[o as usize]
            ),
        ));
        return None;
    }
    Some(size)
}

/// The innermost block of a node, when it is one.
fn own_block<'a>(ctx: &ArrayCtx<'a>, node: u32) -> Option<&'a MBlock> {
    let b = ctx.model.block_of(ctx.net.node_cluster()[node as usize]);
    usize::try_from(b).ok().map(|b| &ctx.model.blocks[b])
}

/// An island with what its places depend on.
struct IslandAt<'a> {
    is: &'a Island,
    anchor: Anchor,
    block: &'a MBlock,
    model: &'a Model,
    /// The macro width and height.
    size: (i32, i32),
    /// The island, for messages.
    place: &'a str,
    /// The node names of the part, for messages.
    names: Option<&'a NodeNames>,
}

/// Place `j` of an island for `node`, whose orientation relative to the block is `rel`, or
/// `None` after an error, which goes to `d`.
fn lay_place(
    isl: &IslandAt<'_>,
    j: u64,
    node: u32,
    rel: Orient,
    own: Option<&MBlock>,
    d: &mut Vec<Diag>,
) -> Option<Placed> {
    let (is, anchor, block, place, names) = (isl.is, isl.anchor, isl.block, isl.place, isl.names);
    let (row, col) = (j / u64::from(is.cols), j % u64::from(is.cols));
    let at_place = format!("{place} place {j} (row {row}, column {col})");
    match place_of(isl, row, col, rel, own) {
        Ok((x, y, orient)) => Some(Placed {
            node,
            x,
            y,
            orient,
            die: anchor == Anchor::Die,
        }),
        Err(Fault::Turned(o)) => {
            d.push(Diag::new(
                codes::ARRAY_TURNED,
                format!(
                    "{at_place}: {} would be in {o:?}; give the island an `orient`",
                    label(names, node)
                ),
            ));
            None
        }
        Err(Fault::Outside) => {
            d.push(Diag::new(
                codes::ARRAY_OUTSIDE,
                format!(
                    "{at_place} is outside the shape of block {} or the die",
                    block.path
                ),
            ));
            None
        }
        Err(Fault::OutsideOwn) => {
            d.push(Diag::new(
                codes::ARRAY_OUTSIDE,
                format!(
                    "{at_place} is outside the shape of block {}, the block of {}",
                    own.map_or("", |b| b.path.as_str()),
                    label(names, node)
                ),
            ));
            None
        }
    }
}

/// The step of an island along x or y that is below the macro size, if any.
fn small_step(is: &Island, (w, h): (i32, i32)) -> Option<i64> {
    let check = |n: u32, step: Option<i64>, offs: Option<&Vec<i32>>, size: i32| -> Option<i64> {
        if n < 2 {
            return None;
        }
        let g = match (step, offs) {
            (Some(s), _) => s,
            (None, Some(v)) => v
                .windows(2)
                .map(|q| i64::from(q[1]) - i64::from(q[0]))
                .min()?,
            (None, None) => return None,
        };
        (g < i64::from(size)).then_some(g)
    };
    let (sx, sy) = steps(is, (w, h));
    check(is.cols, sx, is.xs.as_ref(), w).or_else(|| check(is.rows, sy, is.ys.as_ref(), h))
}

/// The even steps of an island along x and y, if it steps evenly.
fn steps(is: &Island, (w, h): (i32, i32)) -> (Option<i64>, Option<i64>) {
    match (is.pitch, is.channel) {
        (Some(p), _) => (Some(i64::from(p[0])), Some(i64::from(p[1]))),
        (None, Some(c)) => (
            Some(i64::from(w) + i64::from(c[0])),
            Some(i64::from(h) + i64::from(c[1])),
        ),
        (None, None) => (None, None),
    }
}

/// The offset of column or row `i` from the corner.
fn offset(i: u64, step: Option<i64>, offs: Option<&Vec<i32>>) -> Option<i64> {
    match (step, offs) {
        (Some(s), _) => i64::try_from(i).ok()?.checked_mul(s),
        (None, Some(v)) => v.get(usize::try_from(i).ok()?).map(|&x| i64::from(x)),
        (None, None) => None,
    }
}

/// Why a place cannot be laid out.
enum Fault {
    /// Outside the array's block shape or the die, or out of the 32-bit range.
    Outside,
    /// Outside the shape of the macro's own block.
    OutsideOwn,
    /// The macro would be turned.
    Turned(Orient),
}

/// The position and orientation of place (`row`, `col`) of an island for a macro whose
/// orientation relative to the block is `rel`.
fn place_of(
    isl: &IslandAt<'_>,
    row: u64,
    col: u64,
    rel: Orient,
    own: Option<&MBlock>,
) -> Result<(i32, i32, Orient), Fault> {
    let (is, anchor, block, model) = (isl.is, isl.anchor, isl.block, isl.model);
    let (w, h) = isl.size;
    let outside = || Fault::Outside;
    let (sx, sy) = steps(is, (w, h));
    let dx = offset(col, sx, is.xs.as_ref()).ok_or_else(outside)?;
    let dy = offset(row, sy, is.ys.as_ref()).ok_or_else(outside)?;
    let (ax, ay) = (i64::from(is.at[0]), i64::from(is.at[1]));
    let x = match is.corner {
        Corner::Sw | Corner::Nw => ax + dx,
        Corner::Se | Corner::Ne => ax - i64::from(w) - dx,
    };
    let y = match is.corner {
        Corner::Sw | Corner::Se => ay + dy,
        Corner::Nw | Corner::Ne => ay - i64::from(h) - dy,
    };
    let o0 = is.orient.unwrap_or(rel);
    if flips(o0).is_none() {
        return Err(Fault::Turned(o0));
    }
    let flip = match is.mirror {
        ArrayMirror::Cols if col % 2 == 1 => Orient::FN,
        ArrayMirror::Rows if row % 2 == 1 => Orient::FS,
        _ => Orient::N,
    };
    let o = compose(o0, flip);
    let x = i32::try_from(x).map_err(|_| outside())?;
    let y = i32::try_from(y).map_err(|_| outside())?;
    let local = at(x, y, w, h).ok_or_else(outside)?;
    let (r, o) = match anchor {
        Anchor::Die => (local, o),
        Anchor::Block => {
            let size = Point {
                x: i32::try_from(block.bbox.width()).map_err(|_| outside())?,
                y: i32::try_from(block.bbox.height()).map_err(|_| outside())?,
            };
            let r = craft_core::geom::place_rect(local, size, block.orient, block.bbox.lo)
                .ok_or_else(outside)?;
            (r, compose(o, block.orient))
        }
    };
    if !(covered(&r, &block.rects) && inside(&r, &model.die)) {
        return Err(Fault::Outside);
    }
    if own.is_some_and(|b| !covered(&r, &b.rects)) {
        return Err(Fault::OutsideOwn);
    }
    Ok((r.lo.x, r.lo.y, o))
}
