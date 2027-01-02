//! The body view: the nodes of a module (or of the flat body) under a dense local index, with
//! the fanout table, the readers of each node and the waves of the logic.
//!
//! The local index is the position of a node in `ids`, the ascending IDs of the nodes the body
//! knows: its own nodes, the constant and every node that a consumer reads. A body costs memory
//! in proportion to its own size, never to the design. A node is a source (a cut point, the
//! constant, a node of another module, or a node outside the active set) or a logic node (an AND
//! or an XOR of two fanins). A source is a leaf: it is read as it is. The active set says which
//! logic nodes a pass may change; the others are fixed context and behave as sources.
//!
//! What is serial: the walk over the ports, cells, instances and tristates of the module for the
//! uses (`fanouts`; linear in them, and small next to the logic nodes), the merge of the sorted
//! ID lists and one dedup pass over them. Everything per node (classification, the uses per
//! node, the readers, the levels and the waves) runs in parallel.

#![allow(
    clippy::expect_used,
    reason = "every node a lookup asks for is in the sorted ID list that was built from the same module, and the offsets of a body fit u32 (fewer than MAX_NODES nodes)"
)]

use craft_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeId, NodeKind};
use craft_kernel::{Csr, Waves, compact, csr_from_pairs, levels, map_range, sort_by_key};

/// What a node is to the passes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(in crate::map) enum Kind {
    /// A leaf: a cut point, the constant, a node of another module, or fixed context.
    Source,
    /// An AND of two fanin edges.
    And,
    /// An XOR of two fanin edges.
    Xor,
}

/// The body of one module: see the module documentation.
pub(in crate::map) struct Body<'a> {
    pub(in crate::map) ir: &'a BitIr,
    /// The IDs of the known nodes, ascending.
    pub(in crate::map) ids: Vec<u32>,
    /// The uses of each node that divide its area flow: fanins of logic nodes and every other
    /// consumer in the module, at least 1.
    pub(in crate::map) uses: Vec<u32>,
    kind: Vec<Kind>,
    /// The local index of the two fanins of a logic node; `[u32::MAX; 2]` for a source.
    fan: Vec<[u32; 2]>,
    /// Whether the node gets a cut set: the nodes given and every fanin of a logic node.
    listed: Vec<bool>,
    /// The logic nodes that read each node, by fanin edge.
    readers: Csr<u32>,
    /// The waves of the body: wave 0 is the sources, wave `l` the nodes whose longest path to a
    /// source has `l` edges. Each wave is a set that depends on the body only.
    pub(in crate::map) waves: Waves,
}

impl<'a> Body<'a> {
    /// The body of module `m` over `nodes` (ascending, and with every fanin of a logic node that
    /// lies in `m`, as `BitIr::nodes_of` gives them). With `active`, only the logic nodes it
    /// accepts are logic; the others are context.
    pub(in crate::map) fn new(
        ir: &'a BitIr,
        m: BModuleId,
        nodes: &[NodeId],
        active: Option<&(dyn Fn(NodeId) -> bool + Sync)>,
    ) -> Body<'a> {
        debug_assert!(nodes.windows(2).all(|w| w[0].raw() < w[1].raw()));
        let (ids, uses) = fanouts(ir, m, nodes);
        let n = ids.len();
        let in_nodes = |raw: u32| nodes.binary_search_by_key(&raw, |x| x.raw()).is_ok();
        let kind: Vec<Kind> = map_range(n, |i| {
            let raw = ids[i];
            let node = NodeId::new(raw);
            if raw == 0 || ir.node_module(node) != Some(m) || !in_nodes(raw) {
                return Kind::Source;
            }
            let k = match ir.node_kind(node) {
                NodeKind::And => Kind::And,
                NodeKind::Xor => Kind::Xor,
                _ => return Kind::Source,
            };
            if active.is_none_or(|f| f(node)) {
                k
            } else {
                Kind::Source
            }
        });
        let at = |l: Lit| {
            u32::try_from(ids.binary_search(&l.node().raw()).expect("a known node"))
                .expect("fewer than 2^32 nodes")
        };
        let fan: Vec<[u32; 2]> = map_range(n, |i| {
            if kind[i] == Kind::Source {
                return [u32::MAX; 2];
            }
            let [a, b] = ir.fanins(NodeId::new(ids[i]));
            [at(a), at(b)]
        });
        let readers = readers_csr(n, |i| kind[i] != Kind::Source, |i| fan[i]);
        let lv = levels(n, &readers, || Ok(())).expect("the check never fails");
        debug_assert_eq!(lv.done(), n as u64, "a body has no cycle");
        let listed = map_range(n, |i| in_nodes(ids[i]) || !readers.row(i).is_empty());
        let waves = Waves::new(&lv);
        Body {
            ir,
            ids,
            uses,
            kind,
            fan,
            listed,
            readers,
            waves,
        }
    }

    /// The number of known nodes.
    pub(in crate::map) fn len(&self) -> usize {
        self.ids.len()
    }

    /// The kind of the node at local index `i`.
    pub(in crate::map) fn kind(&self, i: usize) -> Kind {
        self.kind[i]
    }

    /// The local index of the fanins of the logic node `i`.
    pub(in crate::map) fn fanin(&self, i: usize) -> [usize; 2] {
        [self.fan[i][0] as usize, self.fan[i][1] as usize]
    }

    /// Whether the node at local index `i` gets a cut set.
    pub(in crate::map) fn listed(&self, i: usize) -> bool {
        self.listed[i]
    }

    /// How many fanin edges of logic nodes read the node at `i`.
    pub(in crate::map) fn logic_uses(&self, i: usize) -> u32 {
        u32::try_from(self.readers.row(i).len()).unwrap_or(u32::MAX)
    }

    /// The local index of node `n`, or `None` when the body does not know it.
    pub(in crate::map) fn index(&self, n: NodeId) -> Option<usize> {
        self.ids.binary_search(&n.raw()).ok()
    }
}

/// The known nodes of a module, ascending (its own nodes, the constant and every node that a
/// consumer reads), and the number of uses of each: fanins of logic nodes and every other
/// consumer of a literal in the module. At least one, for the area-flow division.
fn fanouts(ir: &BitIr, m: BModuleId, nodes: &[NodeId]) -> (Vec<u32>, Vec<u32>) {
    // The literals the logic nodes and the registers read: in parallel over the nodes.
    let per_node: Vec<Vec<u32>> = {
        let step = 1 << 12;
        map_range(nodes.len().div_ceil(step), |b| {
            let mut used: Vec<u32> = Vec::new();
            let mut use_lit = |l: Lit| used.push(l.node().raw());
            for &x in &nodes[b * step..((b + 1) * step).min(nodes.len())] {
                if matches!(ir.node_kind(x), NodeKind::And | NodeKind::Xor) {
                    ir.fanins(x).into_iter().for_each(&mut use_lit);
                }
                if let Some(s) = ir.seq_of(x) {
                    let i = ir.seq_info(s);
                    for l in i.clk.into_iter().chain(i.en).chain([i.data]) {
                        use_lit(l);
                    }
                    for (l, _) in i.async_ctrl.into_iter().chain(i.sync_ctrl) {
                        use_lit(l);
                    }
                }
            }
            used
        })
    };
    // The serial walk over the rest of the module.
    let mut rest: Vec<u32> = Vec::new();
    let mut use_lit = |l: Lit| rest.push(l.node().raw());
    for p in ir.ports_of(m) {
        let info = ir.port_info(p);
        if info.dir == BitPortDir::Out {
            use_lit(Lit::from_raw(info.driver));
        }
    }
    for c in ir.cells_of(m) {
        ir.cell_inputs(c).into_iter().for_each(&mut use_lit);
    }
    for i in ir.insts_of(m) {
        ir.inst_inputs(i).into_iter().for_each(&mut use_lit);
    }
    for t in ir.tris_of(m) {
        use_lit(ir.tri_en(t));
        use_lit(ir.tri_data(t));
    }
    let mut reads: Vec<u32> = per_node.into_iter().flatten().chain(rest).collect();
    sort_by_key(&mut reads, |&u| u);
    let mut ids: Vec<u32> = nodes.iter().map(|n| n.raw()).collect();
    ids.push(0);
    ids.extend(reads.iter().copied());
    sort_by_key(&mut ids, |&u| u);
    ids.dedup();
    // The uses of an ID are the run of it in the sorted list.
    let uses = map_range(ids.len(), |i| {
        let lo = reads.partition_point(|&u| u < ids[i]);
        let hi = reads.partition_point(|&u| u <= ids[i]);
        u32::try_from(hi - lo).unwrap_or(u32::MAX).max(1)
    });
    (ids, uses)
}
/// The readers of each node over the fanin edges of the nodes `is_logic` accepts: row `f` lists
/// the logic nodes that read node `f`, one entry per fanin edge. `fanin(i)` is read for logic
/// nodes only. Built in parallel (blocks of nodes, one write per edge slot).
fn readers_csr(
    n: usize,
    is_logic: impl Fn(usize) -> bool + Sync,
    fanin: impl Fn(usize) -> [u32; 2] + Sync,
) -> Csr<u32> {
    // The edges from a fanin to the logic node that reads it, one per fanin edge.
    let edges = compact(2 * n, |k| is_logic(k / 2));
    let pairs: Vec<(u32, u32)> = map_range(edges.len(), |e| {
        let k = edges[e] as usize;
        (
            fanin(k / 2)[k % 2],
            u32::try_from(k / 2).unwrap_or(u32::MAX),
        )
    });
    csr_from_pairs(n, &pairs).expect("the edges of a body fit the offsets")
}

/// The logic nodes by level (the longest path to a source, in fanin edges; a node that is no logic
/// node is a source), then by local index, which is the order of the node IDs. A level order is a
/// topological order. `logic[i]` says whether node `i` is a logic node and `fanins(i)` gives the
/// local index of its two fanins (read for logic nodes only). The levels come from Kahn's
/// in-degree count (Kahn, 1962) over the fanin edges.
///
/// With `parallel` the count is `craft_kernel::levels` and the sort is the kernel's, so the work is
/// parallel and the result does not depend on the thread count. Without it (a module that runs as
/// one task among others: no parallel range may open inside the task) the same count and the same
/// sort run on the calling thread; both give the same order. The serial count is the one
/// duplicated walk: the kernel's is a parallel block that a task must not open.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a body has fewer than MAX_NODES nodes, so a local index fits u32"
)]
pub(in crate::map) fn level_order(
    logic: &[bool],
    fanins: impl Fn(usize) -> [u32; 2] + Sync,
    parallel: bool,
) -> Vec<u32> {
    let n = logic.len();
    let level = if parallel {
        let readers = readers_csr(n, |i| logic[i], &fanins);
        let lv = levels(n, &readers, || Ok(())).expect("the check never fails");
        debug_assert_eq!(lv.done(), n as u64, "a body has no cycle");
        lv.level
    } else {
        levels_serial(logic, &fanins)
    };
    // A stable sort by level keeps the index order inside a level (the nodes start in index order).
    let key = |v: &u32| level[*v as usize];
    if parallel {
        let at = compact(n, |i| logic[i]);
        let mut order: Vec<u32> = map_range(at.len(), |j| at[j]);
        sort_by_key(&mut order, key);
        order
    } else {
        let mut order: Vec<u32> = (0..n as u32).filter(|&v| logic[v as usize]).collect();
        order.sort_by_key(key);
        order
    }
}

/// `craft_kernel::levels()` on the calling thread, as the level of each node.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a body has fewer than MAX_NODES nodes, so a local index fits u32"
)]
fn levels_serial(logic: &[bool], fanins: &dyn Fn(usize) -> [u32; 2]) -> Vec<u32> {
    let n = logic.len();
    // The readers of each node by fanin edge, as a counted table.
    let mut start = vec![0u32; n + 1];
    for i in (0..n).filter(|&i| logic[i]) {
        for f in fanins(i) {
            start[f as usize + 1] += 1;
        }
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut at = start.clone();
    let mut readers = vec![0u32; start[n] as usize];
    let mut left = vec![0u32; n];
    for i in (0..n).filter(|&i| logic[i]) {
        for f in fanins(i) {
            readers[at[f as usize] as usize] = i as u32;
            at[f as usize] += 1;
            left[i] += 1;
        }
    }
    let mut level = vec![0u32; n];
    let mut now: Vec<u32> = (0..n as u32).filter(|&v| left[v as usize] == 0).collect();
    let mut depth = 0;
    while !now.is_empty() {
        let mut next = Vec::new();
        for &v in &now {
            level[v as usize] = depth;
            for &r in &readers[start[v as usize] as usize..start[v as usize + 1] as usize] {
                left[r as usize] -= 1;
                if left[r as usize] == 0 {
                    next.push(r);
                }
            }
        }
        now = next;
        depth += 1;
    }
    level
}
