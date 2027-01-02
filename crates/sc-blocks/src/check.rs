//! The checked model of a constraint file against the clusters of a netlist part and the die of
//! a base floorplan part: the block tree, the placed shape and orientation of each block, the
//! cluster of each block, the macro rule of each cluster and the macro arrays. Every refused case
//! has its own code; the defaults taken are notes.
//!
//! The work that grows with the design is the pass over the clusters (the innermost block of each
//! and the first macro rule that matches it), parallel over chunks of clusters with
//! `craft_kernel::try_map_costed`; the results come back in cluster order. The checks of the blocks
//! are serial: they grow with the file, not with the design.

use std::collections::BTreeMap;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::hier_name;
use sc_bundle::{BlockKind, Routing};

use crate::dbu::{Constraints, Island, MacroArray};
use crate::file::clip;
use crate::model::{Anchor, MacroRule};
use crate::shape::{
    MAX_RECTS, bbox, covered, first_overlap, flips, inside, place, rect_of, regions, shared,
};
use crate::{Diag, codes};

/// Clusters per chunk of the cluster pass.
const CHUNK: usize = 1 << 14;

/// A checked block.
#[derive(Clone, Debug)]
pub struct MBlock {
    /// The path without leading and trailing `/`.
    pub path: String,
    /// The innermost block whose path holds this one.
    pub parent: Option<u32>,
    /// The index of its master.
    pub master: Option<u32>,
    /// The placed shape; empty after an error of the shape.
    pub rects: Vec<Rect>,
    /// The bounding box of the placed shape.
    pub bbox: Rect,
    /// The orientation (of the mirror set after the check).
    pub orient: Orient,
    /// Hard or soft.
    pub kind: BlockKind,
    /// The density cap.
    pub density_cap: Option<f64>,
    /// The routing policy (the master's for a block with a master).
    pub routing: Option<Routing>,
    /// The utilisation limit: the block's, else the file's.
    pub limit: Option<f64>,
}

/// The checked constraint set.
#[derive(Clone, Debug)]
pub struct Model {
    /// The die.
    pub die: Rect,
    /// The masters by name, index in file order.
    pub masters: Vec<String>,
    /// The blocks in file order; the index is the block id.
    pub blocks: Vec<MBlock>,
    /// The innermost block of each cluster, `-1` none.
    pub cluster_block: Vec<i32>,
    /// The macro rules in file order.
    pub rules: Vec<MacroRule>,
    /// The first rule that matches the macros of each cluster, `-1` none.
    pub cluster_rule: Vec<i32>,
    /// The rule of a macro of no cluster: the first rule with the empty path, `-1` none.
    pub top_rule: i32,
    /// The macro arrays in file order, with their block id.
    pub arrays: Vec<(u32, MacroArray)>,
    /// The box of each blockage of the file, `None` when it is empty.
    pub blockages: Vec<Option<Rect>>,
}

impl Model {
    /// The ancestors of block `b`, innermost first.
    pub fn ancestors(&self, b: u32) -> impl Iterator<Item = u32> + '_ {
        std::iter::successors(self.blocks[b as usize].parent, |&p| {
            self.blocks[p as usize].parent
        })
    }

    /// The innermost block of a node of cluster `cl`, `-1` none.
    #[must_use]
    pub fn block_of(&self, cl: i32) -> i32 {
        usize::try_from(cl)
            .ok()
            .and_then(|c| self.cluster_block.get(c).copied())
            .unwrap_or(-1)
    }

    /// The anchor of a macro of cluster `cl`: its first matching rule's, `None` without one.
    #[must_use]
    pub fn rule_of(&self, cl: i32) -> Option<usize> {
        let r = usize::try_from(cl)
            .ok()
            .and_then(|c| self.cluster_rule.get(c).copied())
            .unwrap_or(self.top_rule);
        usize::try_from(r).ok()
    }

    /// True when a macro of cluster `cl` is anchored to the die.
    #[must_use]
    pub fn die_anchored(&self, cl: i32) -> bool {
        self.rule_of(cl)
            .is_some_and(|r| self.rules[r].anchor == Anchor::Die)
    }

    /// Builds the model of `c` over the cluster paths of a netlist part and the die of a base
    /// floorplan part, and checks it. The diagnostics hold an error for every refused case and
    /// a note for every default taken; the model is meaningful only without errors.
    #[must_use]
    pub fn build(
        file: &crate::model::Constraints,
        cluster_paths: &[String],
        die: [i32; 4],
        dbu_per_um: u32,
    ) -> (Model, Vec<Diag>) {
        let mut d = Vec::new();
        let Ok(units) = craft_core::units::DbuPerMicron::new(dbu_per_um) else {
            // The netlist part reader refuses a zero scale, so this is a part built by hand.
            d.push(Diag::new(
                codes::OFF_GRID,
                "the netlist part has 0 database units per micron".to_owned(),
            ));
            return (Model::empty(), d);
        };
        let c = &crate::dbu::convert(file, units, &mut d);
        let die = rect_of(die).unwrap_or_default();
        let (masters, master_shape) = check_masters(c, &mut d);
        let mut blocks = check_blocks(c, &masters, &master_shape, die, &mut d);
        let path_ix: BTreeMap<&str, u32> = blocks
            .iter()
            .enumerate()
            .map(|(i, b)| (b.path.as_str(), ix(i)))
            .collect();
        let parents: Vec<Option<u32>> = blocks
            .iter()
            .map(|b| hier_name::scopes(&b.path).find_map(|(p, _)| path_ix.get(p).copied()))
            .collect();
        drop(path_ix);
        for (b, p) in blocks.iter_mut().zip(parents) {
            b.parent = p;
        }
        let path_ix: BTreeMap<&str, u32> = blocks
            .iter()
            .enumerate()
            .map(|(i, b)| (b.path.as_str(), ix(i)))
            .collect();
        check_tree(&blocks, &mut d);
        let rule_paths: Vec<&str> = c.macro_rule.iter().map(|r| norm(&r.path)).collect();
        let pass = cluster_pass(cluster_paths, &path_ix, blocks.len(), &rule_paths);
        // A block holds a cluster when the innermost block of one is the block or below it.
        let mut holds = vec![false; blocks.len()];
        for &b in &pass.innermost_used {
            let mut at = Some(b);
            while let Some(j) = at {
                if holds[j as usize] {
                    break;
                }
                holds[j as usize] = true;
                at = blocks[j as usize].parent;
            }
        }
        for (b, h) in blocks.iter().zip(&holds) {
            if !h {
                d.push(Diag::new(
                    codes::NO_CLUSTER,
                    format!("block {} names no cluster of the netlist part", b.path),
                ));
            }
        }
        for (i, (r, hit)) in c.macro_rule.iter().zip(&pass.rule_hit).enumerate() {
            if !norm(&r.path).is_empty() && !hit {
                d.push(Diag::new(
                    codes::RULE_PATH,
                    format!(
                        "macro_rule[{i}] has path {}, which names no cluster",
                        clip(&r.path)
                    ),
                ));
            }
        }
        let arrays = check_arrays(c, &path_ix, &mut d);
        let blockages = check_blockages(c, die, &mut d);
        limit_ok(&mut d, "the file", c.max_utilisation);
        let top_rule = rule_paths
            .iter()
            .position(|p| p.is_empty())
            .map_or(-1, |i| i32::try_from(i).unwrap_or(-1));
        let model = Model {
            die,
            masters: masters.iter().map(|(n, _)| (*n).to_owned()).collect(),
            blocks,
            cluster_block: pass.cluster_block,
            rules: c.macro_rule.clone(),
            cluster_rule: pass.cluster_rule,
            top_rule,
            arrays,
            blockages,
        };
        (model, d)
    }
}

impl Model {
    /// A model with nothing in it, for a file that could not be converted.
    fn empty() -> Model {
        Model {
            die: Rect::default(),
            masters: Vec::new(),
            blocks: Vec::new(),
            cluster_block: Vec::new(),
            rules: Vec::new(),
            cluster_rule: Vec::new(),
            top_rule: -1,
            arrays: Vec::new(),
            blockages: Vec::new(),
        }
    }
}

/// A path without leading and trailing separators.
#[must_use]
pub fn norm(p: &str) -> &str {
    p.trim_matches(hier_name::SEP)
}

fn ix(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

fn show(r: &Rect) -> String {
    format!("[{}, {}, {}, {}]", r.lo.x, r.lo.y, r.hi.x, r.hi.y)
}

/// The masters: their names in file order and their shapes relative to the origin (empty after
/// an error).
#[allow(
    clippy::type_complexity,
    reason = "names with their indices, and the shapes"
)]
fn check_masters<'a>(
    c: &'a Constraints,
    d: &mut Vec<Diag>,
) -> (Vec<(&'a str, u32)>, Vec<Vec<Rect>>) {
    let mut seen = BTreeMap::new();
    let mut names = Vec::with_capacity(c.master.len());
    let mut shapes = Vec::with_capacity(c.master.len());
    for (i, m) in c.master.iter().enumerate() {
        let what = format!("master {}", clip(&m.name));
        if seen.insert(m.name.as_str(), i).is_some() {
            d.push(Diag::new(
                codes::MASTER_TWICE,
                format!("{what} is defined twice"),
            ));
        }
        if m.size.is_some() == m.boxes.is_some() {
            d.push(Diag::new(
                codes::SHAPE_KEYS,
                format!(
                    "{what} gives {} of `size_um` and `boxes_um`; give one",
                    if m.size.is_some() { "both" } else { "neither" }
                ),
            ));
        }
        routing_ok(d, &what, m.routing);
        names.push((m.name.as_str(), ix(i)));
        shapes.push(shape_rel(d, &what, m.size, m.boxes.as_deref()).unwrap_or_default());
    }
    (names, shapes)
}

/// The blocks in file order, each placed, without their parents.
fn check_blocks(
    c: &Constraints,
    masters: &[(&str, u32)],
    master_shape: &[Vec<Rect>],
    die: Rect,
    d: &mut Vec<Diag>,
) -> Vec<MBlock> {
    let mut seen = std::collections::BTreeSet::new();
    let mut no_orient = Vec::new();
    let mut out = Vec::with_capacity(c.block.len());
    for b in &c.block {
        let path = norm(&b.path).to_owned();
        let what = format!("block {}", clip(&path));
        if !seen.insert(path.clone()) {
            d.push(Diag::new(
                codes::BLOCK_TWICE,
                format!("{what} is given twice"),
            ));
        }
        let master = b.master.as_deref().and_then(|m| {
            let found = masters.iter().find(|(n, _)| *n == m).map(|(_, i)| *i);
            if found.is_none() {
                d.push(Diag::new(
                    codes::UNKNOWN_MASTER,
                    format!(
                        "{what} names master {}, which the file does not define",
                        clip(m)
                    ),
                ));
            }
            found
        });
        let given = [b.master.is_some(), b.size.is_some(), b.boxes.is_some()];
        if given.iter().filter(|g| **g).count() != 1 {
            d.push(Diag::new(
                codes::SHAPE_KEYS,
                format!(
                    "{what} gives {} of `master`, `size_um` and `boxes_um`; give one",
                    given.iter().filter(|g| **g).count()
                ),
            ));
        }
        if b.master.is_some() && b.routing.is_some() {
            d.push(Diag::new(
                codes::MASTER_ROUTING,
                format!("{what} gives `routing`, which its master owns"),
            ));
        }
        let orient = b.orient.unwrap_or_else(|| {
            no_orient.push(path.clone());
            Orient::N
        });
        let mirror = flips(orient).is_some();
        if !mirror {
            d.push(Diag::new(
                codes::ORIENT_TURNED,
                format!("{what} has orientation {orient:?}; version 1 has N, FN, FS and S"),
            ));
        }
        if let Some(cap) = b.density_cap
            && !(cap.is_finite() && (0.0..=1.0).contains(&cap))
        {
            d.push(Diag::new(
                codes::DENSITY_CAP,
                format!("{what} has density_cap {cap}; it is a number from 0 to 1"),
            ));
        }
        routing_ok(d, &what, b.routing);
        let own_limit = limit_ok(d, &what, b.max_utilisation);
        let rects = place_block(d, &what, b, master, master_shape, orient, die);
        let routing = match master {
            Some(m) => c.master[m as usize].routing,
            None => b.routing,
        };
        out.push(MBlock {
            bbox: bbox(&rects).unwrap_or_default(),
            path,
            parent: None,
            master,
            rects,
            orient,
            kind: b.kind,
            density_cap: b.density_cap,
            routing,
            limit: own_limit.or(c.max_utilisation.filter(|v| v.is_finite() && *v > 0.0)),
        });
    }
    if let Some(first) = no_orient.first() {
        d.push(Diag::new(
            codes::DEFAULT_ORIENT,
            format!(
                "{} blocks have no `orient` and take N (first: {})",
                no_orient.len(),
                clip(first)
            ),
        ));
    }
    out
}

/// The placed shape of block `b` (its master's or its own), each rectangle checked against the
/// die; empty after an error.
fn place_block(
    d: &mut Vec<Diag>,
    what: &str,
    b: &crate::dbu::Block,
    master: Option<u32>,
    master_shape: &[Vec<Rect>],
    orient: Orient,
    die: Rect,
) -> Vec<Rect> {
    let mirror = flips(orient).is_some();
    let rel = match master {
        Some(m) => Some(master_shape[m as usize].clone()).filter(|v| !v.is_empty()),
        None if b.master.is_none() => shape_rel(d, what, b.size, b.boxes.as_deref()),
        None => None,
    };
    let rects = match rel.as_deref().and_then(bbox) {
        Some(q) if mirror => {
            let at = Point {
                x: b.at[0],
                y: b.at[1],
            };
            let placed = rel
                .as_deref()
                .and_then(|r| place(r, [q.hi.x, q.hi.y], orient, at));
            if placed.is_none() {
                d.push(Diag::new(
                    codes::COORD_RANGE,
                    format!("{what} at {:?} leaves the 32-bit range", b.at),
                ));
            }
            placed.unwrap_or_default()
        }
        _ => Vec::new(),
    };
    for r in &rects {
        if !inside(r, &die) {
            d.push(Diag::new(
                codes::OUTSIDE_DIE,
                format!(
                    "{what} box {} is not inside the die {}",
                    show(r),
                    show(&die)
                ),
            ));
        }
    }
    rects
}

/// Every block inside its parent, siblings apart.
fn check_tree(blocks: &[MBlock], d: &mut Vec<Diag>) {
    for b in blocks {
        let Some(p) = b.parent else { continue };
        let pb = &blocks[p as usize];
        if pb.rects.is_empty() {
            continue;
        }
        for r in &b.rects {
            if !covered(r, &pb.rects) {
                d.push(Diag::new(
                    codes::OUTSIDE_PARENT,
                    format!(
                        "block {} box {} is not inside its parent block {}",
                        b.path,
                        show(r),
                        pb.path
                    ),
                ));
            }
        }
    }
    // Siblings by parent, swept by the left edge of the bounding box: a pair is compared only
    // when the boxes meet along x.
    let mut order: Vec<usize> = (0..blocks.len())
        .filter(|&i| !blocks[i].rects.is_empty())
        .collect();
    order.sort_by_key(|&i| (blocks[i].parent, blocks[i].bbox.lo.x, i));
    let mut pairs = Vec::new();
    for (k, &i) in order.iter().enumerate() {
        let a = &blocks[i];
        for &j in &order[k + 1..] {
            let b = &blocks[j];
            if b.parent != a.parent || b.bbox.lo.x >= a.bbox.hi.x {
                break;
            }
            if a.rects
                .iter()
                .any(|r| b.rects.iter().any(|q| shared(r, q) > 0))
            {
                pairs.push((i.min(j), i.max(j)));
            }
        }
    }
    pairs.sort_unstable();
    for (i, j) in pairs {
        d.push(Diag::new(
            codes::SIBLING_OVERLAP,
            format!(
                "sibling blocks {} {} and {} {} overlap",
                blocks[i].path,
                show(&blocks[i].bbox),
                blocks[j].path,
                show(&blocks[j].bbox)
            ),
        ));
    }
}

/// What the cluster pass finds.
struct ClusterPass {
    cluster_block: Vec<i32>,
    cluster_rule: Vec<i32>,
    /// The blocks that are the innermost block of a cluster, ascending.
    innermost_used: Vec<u32>,
    /// Per rule: some cluster is at or below its path.
    rule_hit: Vec<bool>,
}

/// Per cluster its innermost block and its first macro rule, parallel over chunks of clusters
/// in cluster order; the memory is the two columns and one flag per block and rule per chunk.
fn cluster_pass(
    paths: &[String],
    path_ix: &BTreeMap<&str, u32>,
    nblocks: usize,
    rules: &[&str],
) -> ClusterPass {
    let ranges: Vec<(usize, usize)> = (0..paths.len())
        .step_by(CHUNK)
        .map(|lo| (lo, (lo + CHUNK).min(paths.len())))
        .collect();
    // The rules by path, so a cluster looks up its own path and each of its scopes: the work per
    // cluster is its depth, not the number of rules.
    let mut by_path: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (r, rp) in rules.iter().enumerate() {
        by_path.entry(rp).or_default().push(r);
    }
    let chunks = craft_kernel::try_map_costed(
        &ranges,
        |&(lo, hi)| (hi - lo) as u64,
        |_, &(lo, hi)| {
            // Sized by the blocks, not by the paths: a path given twice is one entry.
            let mut used = vec![false; nblocks];
            let mut hit = vec![false; rules.len()];
            let mut blocks = Vec::with_capacity(hi - lo);
            let mut first = Vec::with_capacity(hi - lo);
            for p in &paths[lo..hi] {
                let p = norm(p);
                let b = std::iter::once(p)
                    .chain(hier_name::scopes(p).map(|(s, _)| s))
                    .find_map(|s| path_ix.get(s).copied());
                if let Some(b) = b {
                    used[b as usize] = true;
                }
                blocks.push(b.map_or(-1, |b| i32::try_from(b).unwrap_or(-1)));
                let mut f = usize::MAX;
                let scopes = std::iter::once(p)
                    .chain(hier_name::scopes(p).map(|(s, _)| s))
                    .chain(std::iter::once(""));
                for s in scopes {
                    for &r in by_path.get(s).map_or(&[][..], Vec::as_slice) {
                        hit[r] = true;
                        f = f.min(r);
                    }
                }
                first.push(i32::try_from(f).unwrap_or(-1));
            }
            Ok((blocks, first, used, hit))
        },
    )
    .unwrap_or_default();
    let mut out = ClusterPass {
        cluster_block: Vec::with_capacity(paths.len()),
        cluster_rule: Vec::with_capacity(paths.len()),
        innermost_used: Vec::new(),
        rule_hit: vec![false; rules.len()],
    };
    let mut used = vec![false; nblocks];
    for (b, f, u, h) in chunks {
        out.cluster_block.extend(b);
        out.cluster_rule.extend(f);
        for (a, x) in used.iter_mut().zip(u) {
            *a |= x;
        }
        for (a, x) in out.rule_hit.iter_mut().zip(h) {
            *a |= x;
        }
    }
    out.innermost_used = (0..used.len()).filter(|&i| used[i]).map(ix).collect();
    out
}

/// The macro arrays with their block ids, and the notes of their defaults.
fn check_arrays(
    c: &Constraints,
    path_ix: &BTreeMap<&str, u32>,
    d: &mut Vec<Diag>,
) -> Vec<(u32, MacroArray)> {
    let mut out = Vec::new();
    let (mut no_count, mut no_orient) = (Vec::new(), Vec::new());
    for (i, a) in c.macro_array.iter().enumerate() {
        let what = format!("macro_array[{i}] (block {})", clip(&a.block));
        let block = norm(&a.block);
        if hier_name::below(block, norm(&a.path)).is_none() {
            d.push(Diag::new(
                codes::ARRAY_SELECT,
                format!(
                    "{what} has path {}, which is not its block or below it",
                    clip(&a.path)
                ),
            ));
        }
        if a.size.is_some_and(|s| s[0] <= 0 || s[1] <= 0) {
            d.push(Diag::new(
                codes::ARRAY_SELECT,
                format!(
                    "{what} has size {:?}; width and height are above 0",
                    a.size.unwrap_or_default()
                ),
            ));
        }
        if a.island.is_empty() {
            d.push(Diag::new(codes::ISLAND, format!("{what} has no island")));
        }
        for (k, is) in a.island.iter().enumerate() {
            let place = format!("macro_array[{i}].island[{k}]");
            if let Some(m) = island_fault(is) {
                d.push(Diag::new(codes::ISLAND, format!("{place}: {m}")));
            }
            if let Some(o) = is.orient
                && flips(o).is_none()
            {
                d.push(Diag::new(
                    codes::ORIENT_TURNED,
                    format!("{place} has orientation {o:?}; version 1 has N, FN, FS and S"),
                ));
            }
            if is.mirror != crate::model::ArrayMirror::None && is.orient.is_none() {
                d.push(Diag::new(
                    codes::ISLAND_MIRROR,
                    format!("{place} alternates its mirroring without `orient`; give the orientation of its first row and column"),
                ));
            }
            if is.count.is_none() {
                no_count.push(place.clone());
            }
            if is.orient.is_none() {
                no_orient.push(place);
            }
        }
        match path_ix.get(block) {
            Some(&b) => out.push((b, a.clone())),
            None => d.push(Diag::new(
                codes::ARRAY_BLOCK,
                format!("{what} names no block of the file"),
            )),
        }
    }
    for (code, list, what) in [
        (
            codes::DEFAULT_COUNT,
            &no_count,
            "have no `count` and fill rows * cols places",
        ),
        (
            codes::DEFAULT_ISLAND_ORIENT,
            &no_orient,
            "have no `orient` and keep the orientation of each macro in the base part",
        ),
    ] {
        if let Some(first) = list.first() {
            d.push(Diag::new(
                code,
                format!("{} islands {what} (first: {first})", list.len()),
            ));
        }
    }
    out
}

/// What is wrong with the keys of an island, if anything.
fn island_fault(is: &Island) -> Option<String> {
    let places = u64::from(is.rows) * u64::from(is.cols);
    let steps = usize::from(is.pitch.is_some())
        + usize::from(is.channel.is_some())
        + usize::from(is.xs.is_some() || is.ys.is_some());
    let ascending = |v: &Option<Vec<i32>>, n: u32| {
        v.as_ref().is_none_or(|v| {
            v.len() as u64 == u64::from(n)
                && v.first() == Some(&0)
                && v.windows(2).all(|w| w[0] < w[1])
        })
    };
    if is.rows == 0 || is.cols == 0 {
        Some("`rows` and `cols` are 1 or more".to_owned())
    } else if steps != 1 {
        Some("give exactly one of `pitch_um`, `channel_um` and `xs_um` with `ys_um`".to_owned())
    } else if is.xs.is_some() != is.ys.is_some() {
        Some("`xs_um` and `ys_um` come together".to_owned())
    } else if !ascending(&is.xs, is.cols) || !ascending(&is.ys, is.rows) {
        Some(
            "`xs_um` has one offset per column and `ys_um` one per row, from 0, strictly ascending"
                .to_owned(),
        )
    } else if is.channel.is_some_and(|c| c[0] < 0 || c[1] < 0) {
        Some("`channel_um` is 0 or more".to_owned())
    } else if is.pitch.is_some_and(|p| p[0] <= 0 || p[1] <= 0) {
        Some("`pitch_um` is above 0".to_owned())
    } else if is.count.is_some_and(|n| n == 0 || u64::from(n) > places) {
        Some(format!("`count` is from 1 to rows * cols = {places}"))
    } else {
        None
    }
}

fn check_blockages(c: &Constraints, die: Rect, d: &mut Vec<Diag>) -> Vec<Option<Rect>> {
    for (i, b) in c.blockage.iter().enumerate() {
        let ok_box = rect_of(b.r#box).is_some_and(|r| inside(&r, &die));
        let ok_cap = b.density_cap.is_finite() && (0.0..=1.0).contains(&b.density_cap);
        if !ok_box || !ok_cap {
            d.push(Diag::new(
                codes::BLOCKAGE,
                format!(
                    "blockage[{i}] has box {:?} and density_cap {}: the box is not empty and inside the die {}, the cap from 0 to 1",
                    b.r#box,
                    b.density_cap,
                    show(&die)
                ),
            ));
        }
    }
    c.blockage.iter().map(|b| rect_of(b.r#box)).collect()
}

/// A utilisation limit, `None` and `BLK0027` when it is not a number above 0.
fn limit_ok(d: &mut Vec<Diag>, what: &str, v: Option<f64>) -> Option<f64> {
    match v {
        Some(v) if v.is_finite() && v > 0.0 => Some(v),
        Some(v) => {
            d.push(Diag::new(
                codes::UTIL_LIMIT,
                format!("max_utilisation {v} of {what} is not a number above 0"),
            ));
            None
        }
        None => None,
    }
}

fn routing_ok(d: &mut Vec<Diag>, what: &str, r: Option<Routing>) {
    if let Some(Routing::Feedthrough { h, v } | Routing::Over { h, v }) = r
        && !(h.is_finite() && v.is_finite() && h >= 0.0 && v >= 0.0)
    {
        d.push(Diag::new(
            codes::CAPACITY,
            format!("{what} has routing capacity h = {h}, v = {v}; each is a number of 0 or more"),
        ));
    }
}

/// A shape relative to the origin from `size` or `boxes` (at most one is given; the caller
/// reports `BLK0014`): `None` without one or after an error.
fn shape_rel(
    d: &mut Vec<Diag>,
    what: &str,
    size: Option<[i32; 2]>,
    boxes: Option<&[[i32; 4]]>,
) -> Option<Vec<Rect>> {
    let rel = match (size, boxes) {
        (Some(s), None) => {
            let Some(r) = rect_of([0, 0, s[0], s[1]]) else {
                d.push(Diag::new(
                    codes::EMPTY_SHAPE,
                    format!("{what} has size {} x {}; both are above 0", s[0], s[1]),
                ));
                return None;
            };
            vec![r]
        }
        (None, Some(b)) => {
            if b.len() > MAX_RECTS {
                d.push(Diag::new(
                    codes::SHAPE_RECTS,
                    format!("{what} has {} rectangles, more than {MAX_RECTS}", b.len()),
                ));
                return None;
            }
            if b.is_empty() {
                d.push(Diag::new(
                    codes::EMPTY_SHAPE,
                    format!("{what} has `boxes_um = []`"),
                ));
                return None;
            }
            let mut v = Vec::with_capacity(b.len());
            for bx in b {
                let Some(r) = rect_of(*bx) else {
                    d.push(Diag::new(
                        codes::EMPTY_SHAPE,
                        format!("{what} has the empty box {bx:?}"),
                    ));
                    return None;
                };
                v.push(r);
            }
            v
        }
        _ => return None,
    };
    let q = bbox(&rel)?;
    if q.lo.x != 0 || q.lo.y != 0 {
        d.push(Diag::new(
            codes::SHAPE_ORIGIN,
            format!(
                "{what} has boxes whose bounding box starts at ({}, {}), not at (0, 0)",
                q.lo.x, q.lo.y
            ),
        ));
        return None;
    }
    if let Some((a, b)) = first_overlap(&rel) {
        d.push(Diag::new(
            codes::SHAPE_OVERLAP,
            format!(
                "{what} has the overlapping boxes {} and {}",
                show(&rel[a]),
                show(&rel[b])
            ),
        ));
        return None;
    }
    let n = regions(&rel);
    if n > 1 {
        d.push(Diag::new(
            codes::SHAPE_PARTS,
            format!("{what} has boxes in {n} parts that do not touch"),
        ));
        return None;
    }
    Some(rel)
}
