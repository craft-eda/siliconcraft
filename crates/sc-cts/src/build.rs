//! The tree builder interface (extension point E1) and the default builder, buffered greedy
//! DME.
//!
//! [`GreedyDme`] builds one tree:
//!
//! 1. The sinks that are not `direct` are cut into leaf clusters ([`crate::cluster`]); each
//!    cluster is a zero-skew subtree with one buffer at its root.
//! 2. The cluster buffers and the `direct` sinks (gate inputs, whose offset is the latency of
//!    the tree below them) are merged by greedy DME with buffering per merge
//!    ([`crate::dme`]).
//! 3. The root of the merged tree gets a buffer if it has none, and a buffer at the root pin
//!    drives the wire to it (`root_buffer`).
//! 4. Embedding, top down: each region is reduced to its point nearest the point of its
//!    parent, the root's to the point nearest the tree's root pin \[@chao92; @boese92\]. A
//!    planned wire longer than the distance keeps the difference as its detour.
//!
//! The arena of a tree is sized by its own sinks (about two nodes of 96 bytes per sink, plus
//! the R-tree of a round), and the trees of a design are built in parallel by the caller, so
//! the peak is the threads times the largest tree.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use craft_kernel::Job;

use crate::cluster::clusters;
use crate::codes::INTERNAL;
use crate::dme::{Cx, NO_CELL, NONE, Node, greedy};
use crate::geom::Trr;
use crate::model::{BuildLimits, DelayModel, pick_cell};
use craft_core::geom::manhattan;

/// A sink of a tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sink {
    /// Where its pin is.
    pub at: Point,
    /// Its input capacitance in fF, the larger of the two edges.
    pub cap_ff: f64,
    /// The library cell and pin of the sink, as `sc_buffer::StageSink::pin`: a model that times
    /// stages ([`crate::model::DelayModel::stage`]) reads its capacitance per edge and its
    /// thresholds there; `None` for a sink with no cell pin (`cap_ff` on both edges).
    pub pin: Option<(LibCellId, u16)>,
    /// The latency it needs on top of the tree in ps: 0 for a register, the latency of the
    /// tree below for a gate.
    pub offset_ps: f64,
    /// Merged above the leaf clusters (a gate input), not clustered with the registers.
    pub direct: bool,
}

/// The input of one tree.
#[derive(Clone, Copy, Debug)]
pub struct TreeInput<'a> {
    /// Where the root pin is.
    pub root: Point,
    /// The sinks.
    pub sinks: &'a [Sink],
    /// Whether the root pin is the output of a gate of the tree above. The buffer at such a
    /// pin takes the first cell that keeps the limits, so the gate drives the least input; at
    /// a clock source it takes the fastest.
    pub gate_root: bool,
}

/// What a node of a built tree is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// The root pin.
    Root,
    /// A buffer of the cell with this index in the model; its input pin is at the point.
    Buffer(u16),
    /// A point of the planned topology.
    Steiner,
    /// The sink with this index.
    Sink(u32),
}

/// What a buffer of a built tree is for; the clock tree record keeps it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    /// A stage of the clustering, from the leaf clusters up.
    #[default]
    Cluster,
    /// A repeater on a line: the way from the root to the top of the tree, or a repeater of a
    /// gathering level.
    Line,
    /// A delay stage that makes up the lead of a node or a gate input over its level.
    Delay,
    /// A stage the balance of a built tree added.
    Tune,
    /// The buffer of the root pin.
    Root,
}

/// One node of a built tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltNode {
    /// What it is.
    pub kind: NodeKind,
    /// Its parent, [`NONE`] for the root; parents come before their children.
    pub parent: u32,
    /// Its point.
    pub at: Point,
    /// The planned wire to the parent in database units, detour included.
    pub wire_dbu: i64,
    /// The part of the planned wire beyond the rectilinear distance to the parent.
    pub detour_dbu: i64,
    /// What the buffer is for; `Cluster` for a node that is not a buffer.
    pub stage: Stage,
}

/// A built tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Built {
    /// The nodes, the root first, parents before children.
    pub nodes: Vec<BuiltNode>,
    /// The leaf clusters.
    pub clusters: u32,
    /// Merges or clusters whose stage breaks a limit even with the strongest cell.
    pub over_limit: u32,
    /// The wire of the stems of the padded nodes in database units (part of the planned
    /// wire): the delay that balances a level after its whole stages.
    pub stem_dbu: i64,
    /// The slew in ps at the input of the driver of the root (the rising edge), which drives the
    /// first stage: at the root pin for an ideal driver, at the gate input for a gate; the caller
    /// sets it before [`crate::evaluate`].
    pub root_slew_ps: f64,
    /// The same slew on the falling edge; a model without edges reads `root_slew_ps` only.
    pub root_fall_slew_ps: f64,
    /// The driver of the root pin as the model names it ([`crate::model::Drive::Root`]), whose
    /// delay counts in the latencies; `None` for an ideal driver.
    pub root_drive: Option<u32>,
}

/// A clock tree builder: sinks with offsets and limits in, a buffered, embedded tree out.
pub trait TreeBuilder: Sync {
    /// The name recorded with the tree.
    fn name(&self) -> &'static str;

    /// Builds the tree of `input`.
    ///
    /// # Errors
    /// What the builder reports; `KRN0002` and `KRN0003` from `job`.
    fn build(
        &self,
        input: &TreeInput<'_>,
        model: &dyn DelayModel,
        lim: &BuildLimits,
        job: &Job,
    ) -> Result<Built, Diagnostic>;
}

/// Buffered greedy DME with leaf clusters and sink offsets.
#[derive(Clone, Copy, Debug, Default)]
pub struct GreedyDme;

impl TreeBuilder for GreedyDme {
    fn name(&self) -> &'static str {
        "greedy_dme"
    }

    fn build(
        &self,
        input: &TreeInput<'_>,
        model: &dyn DelayModel,
        lim: &BuildLimits,
        job: &Job,
    ) -> Result<Built, Diagnostic> {
        let mut out = Built {
            nodes: vec![BuiltNode {
                kind: NodeKind::Root,
                parent: NONE,
                at: input.root,
                wire_dbu: 0,
                detour_dbu: 0,
                stage: Stage::Cluster,
            }],
            ..Built::default()
        };
        if input.sinks.is_empty() || model.cells().is_empty() {
            return Ok(out);
        }
        let n = u32::try_from(input.sinks.len())
            .map_err(|_| Diagnostic::new(INTERNAL, "a clock tree has more than 2^32 sinks"))?;
        let cx = Cx { model, lim, job };
        let (clustered, direct): (Vec<u32>, Vec<u32>) =
            (0..n).partition(|&s| !input.sinks[s as usize].direct);
        let cl = clusters(input.sinks, clustered, &cx)?;
        out.clusters = u32::try_from(cl.len()).unwrap_or(u32::MAX);
        let mut nodes: Vec<Node> = Vec::with_capacity(2 * input.sinks.len());
        let mut active: Vec<u32> = Vec::with_capacity(cl.len() + direct.len());
        for c in cl {
            out.over_limit += u32::from(!c.fits);
            let base = u32::try_from(nodes.len()).unwrap_or(NONE);
            for mut v in c.nodes {
                for k in &mut v.kids {
                    if *k != NONE {
                        *k += base;
                    }
                }
                nodes.push(v);
            }
            active.push(base + c.root);
        }
        for s in direct {
            let k = &input.sinks[s as usize];
            active.push(u32::try_from(nodes.len()).unwrap_or(NONE));
            nodes.push(Node::leaf(s, Trr::point(k.at), k.cap_ff, k.offset_ps));
        }
        active.sort_unstable();
        let mut over = 0;
        let top = greedy(&mut nodes, active, &cx, true, &mut over)?;
        out.over_limit += over;
        if nodes[top as usize].cell == NO_CELL {
            let t = nodes[top as usize];
            let (c, fits) = pick_cell(model, lim, t.below.cap, t.w);
            out.over_limit += u32::from(!fits);
            nodes[top as usize].cell = u16::try_from(c).unwrap_or(NO_CELL);
        }
        let top = root_buffer(&mut nodes, top, input.root, model, lim, false, &mut out)?;
        embed(&nodes, top, input.root, &mut out.nodes);
        Ok(out)
    }
}

/// Puts a buffer at the root pin that drives the wire to `top`, so the root (a port, or a
/// gate of the tree above, which may be weak) drives one buffer input and no wire: the first
/// cell that keeps the limits, or with `fastest` the one with the least delay there. Returns
/// the new top.
///
/// # Errors
/// `CTS0101` past 2^32 nodes.
pub(crate) fn root_buffer(
    nodes: &mut Vec<Node>,
    top: u32,
    root: Point,
    model: &dyn DelayModel,
    lim: &BuildLimits,
    fastest: bool,
    out: &mut Built,
) -> Result<u32, Diagnostic> {
    let t = nodes[top as usize];
    let (s, w) = t.above(model);
    let e = t.arc.dist(&Trr::point(root));
    let wire = model.wire();
    let load = s.cap + wire.cap(e);
    let wel = w + wire.elmore(e, s.cap);
    let (c, fits) = if fastest {
        crate::level::fastest_cell(model, lim, load, wel)
    } else {
        pick_cell(model, lim, load, wel)
    };
    out.over_limit += u32::from(!fits);
    let d = wire.elmore(e, s.cap);
    let id = u32::try_from(nodes.len())
        .map_err(|_| Diagnostic::new(INTERNAL, "a clock tree has more than 2^32 nodes"))?;
    nodes.push(Node {
        arc: Trr::point(root),
        below: crate::merge::Side {
            tmax: s.tmax + d,
            tmin: s.tmin + d,
            cap: load,
        },
        w: wel,
        kids: [top, NONE],
        e: [e, 0],
        sink: NONE,
        cell: u16::try_from(c).unwrap_or(NO_CELL),
        in_slew: f64::NAN,
        stage: Stage::Root,
    });
    Ok(id)
}

fn push(
    out: &mut Vec<BuiltNode>,
    kind: NodeKind,
    parent: u32,
    at: Point,
    wire: i64,
    dist: i64,
    stage: Stage,
) -> u32 {
    let id = u32::try_from(out.len()).unwrap_or(NONE);
    out.push(BuiltNode {
        kind,
        parent,
        at,
        wire_dbu: wire.max(dist),
        detour_dbu: (wire - dist).max(0),
        stage,
    });
    id
}

/// The top-down phase: points from regions, nodes in preorder.
pub(crate) fn embed(nodes: &[Node], top: u32, root: Point, out: &mut Vec<BuiltNode>) {
    // (arena node, built parent, parent point, planned wire)
    let mut stack: Vec<(u32, u32, Point, i64)> = vec![(top, 0, root, 0)];
    while let Some((i, par, pp, e)) = stack.pop() {
        let v = &nodes[i as usize];
        let p = v.arc.nearest(pp);
        let d = manhattan(pp, p);
        let mut parent = par;
        let mut wire = e;
        let mut dist = d;
        if v.cell != NO_CELL {
            parent = push(out, NodeKind::Buffer(v.cell), par, p, e, d, v.stage);
            (wire, dist) = (0, 0);
        }
        if v.kids[0] == NONE {
            push(
                out,
                NodeKind::Sink(v.sink),
                parent,
                p,
                wire,
                dist,
                Stage::Cluster,
            );
            continue;
        }
        let here = if v.cell == NO_CELL {
            push(
                out,
                NodeKind::Steiner,
                parent,
                p,
                wire,
                dist,
                Stage::Cluster,
            )
        } else {
            parent
        };
        // A delay buffer has one child, at its own point.
        if v.kids[1] != NONE {
            stack.push((v.kids[1], here, p, v.e[1]));
        }
        stack.push((v.kids[0], here, p, v.e[0]));
    }
}
