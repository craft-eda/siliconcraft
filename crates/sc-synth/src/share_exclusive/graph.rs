//! The dense graph of one Word IR module that the sharing of exclusive operators walks, and the
//! contraction of it that keeps the module acyclic while operators are merged.
//!
//! A node is an op, numbered by its place in the list of the live ops of the module. The edges
//! go from the producer of a value to the op that reads it, except into a `reg`: a register
//! reads in the next cycle, so its operands are no combinational path. Everything else passes,
//! an instance and a clock gate included, as a path through it is possible.
//!
//! Memory is one node per op and one edge per operand, so the graph of a module is the size of
//! the module and nothing in it depends on the design.

use sc_word::{OpId, OpKind, ValueId, ValueRank, WModuleId, WordIr};

/// One module as a dense graph.
pub(super) struct ModGraph {
    /// The live ops of the module, in ID order.
    pub ops: Vec<OpId>,
    /// The kind of each op.
    pub kinds: Vec<OpKind>,
    /// The operands of each op.
    pub args: Vec<Vec<ValueId>>,
    /// The readers of each op: the node of the reader and the operand position.
    pub users: Vec<Vec<(u32, u32)>>,
    /// The nodes that no cycle of words touches, in an order in which every node comes after
    /// the nodes it reads.
    pub order: Vec<u32>,
    /// True for a node on a cycle of words or downstream of one.
    pub cyclic: Vec<bool>,
    rank: ValueRank,
    val_node: Vec<u32>,
}

impl ModGraph {
    /// Reads module `m`.
    pub(super) fn load(ir: &WordIr, m: WModuleId) -> ModGraph {
        let ops = ir.ops_of(m);
        let rank = ValueRank::of_results(ir, &ops);
        let mut val_node = vec![u32::MAX; rank.len()];
        for (i, op) in ops.iter().enumerate() {
            for r in ir.op_results(*op) {
                if let Some(k) = rank.rank(r) {
                    val_node[k as usize] = u32::try_from(i).unwrap_or(u32::MAX);
                }
            }
        }
        let kinds: Vec<OpKind> = ops.iter().map(|o| ir.op_kind(*o)).collect();
        let args: Vec<Vec<ValueId>> = ops.iter().map(|o| ir.op_args(*o)).collect();
        let mut g = ModGraph {
            ops,
            kinds,
            args,
            users: Vec::new(),
            order: Vec::new(),
            cyclic: Vec::new(),
            rank,
            val_node,
        };
        let n = g.ops.len();
        let mut users: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n];
        for (u, args) in g.args.iter().enumerate() {
            for (pos, a) in args.iter().enumerate() {
                if let Some(p) = g.node_of(*a) {
                    users[p as usize].push((
                        u32::try_from(u).unwrap_or(u32::MAX),
                        u32::try_from(pos).unwrap_or(u32::MAX),
                    ));
                }
            }
        }
        g.users = users;
        g.order_nodes();
        g
    }

    /// The node that makes value `v`, none for a value of another module.
    pub(super) fn node_of(&self, v: ValueId) -> Option<u32> {
        let r = self.rank.rank(v.raw())?;
        let n = self.val_node[r as usize];
        (n != u32::MAX).then_some(n)
    }

    /// The number of nodes.
    pub(super) fn len(&self) -> usize {
        self.ops.len()
    }

    /// Whether the edge into the reader `u` is a combinational path.
    pub(super) fn passes(&self, u: u32) -> bool {
        self.kinds[u as usize] != OpKind::Reg
    }

    /// Fills `order` and `cyclic` by Kahn's algorithm from the sources: what is left is on a
    /// cycle of words or reads one. A cycle of words is rare and the nodes near one are left alone.
    fn order_nodes(&mut self) {
        let n = self.len();
        let mut indeg = vec![0u32; n];
        for us in &self.users {
            for (u, _) in us {
                if self.passes(*u) {
                    indeg[*u as usize] += 1;
                }
            }
        }
        let mut queue: Vec<u32> = (0..n)
            .filter(|i| indeg[*i] == 0)
            .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
            .collect();
        let mut head = 0;
        while head < queue.len() {
            let p = queue[head];
            head += 1;
            for (u, _) in &self.users[p as usize] {
                if self.passes(*u) {
                    indeg[*u as usize] -= 1;
                    if indeg[*u as usize] == 0 {
                        queue.push(*u);
                    }
                }
            }
        }
        let mut cyclic = vec![true; n];
        for p in &queue {
            cyclic[*p as usize] = false;
        }
        self.order = queue;
        self.cyclic = cyclic;
    }
}

/// The graph with the merged operators contracted to one node, to find whether a new merge
/// would close a loop. Only roots are looked at; the members of a root are the original nodes
/// that were merged into it.
pub(super) struct Contract {
    parent: Vec<u32>,
    members: Vec<Vec<u32>>,
    /// Edges that the sharing adds: from the producer of an operand or of a select to the
    /// shared operator.
    extra: Vec<Vec<u32>>,
    stamp: Vec<u32>,
    now: u32,
    /// Edges walked in all searches, for the work bound.
    pub work: u64,
}

impl Contract {
    pub(super) fn new(n: usize) -> Contract {
        Contract {
            parent: (0..n)
                .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
                .collect(),
            members: vec![Vec::new(); n],
            extra: vec![Vec::new(); n],
            stamp: vec![0; n],
            now: 0,
            work: 0,
        }
    }

    pub(super) fn find(&mut self, mut x: u32) -> u32 {
        while self.parent[x as usize] != x {
            let up = self.parent[self.parent[x as usize] as usize];
            self.parent[x as usize] = up;
            x = up;
        }
        x
    }

    /// Merges `nodes` into one root and returns it. The root is the lowest node.
    pub(super) fn merge(&mut self, nodes: &[u32]) -> u32 {
        let mut roots: Vec<u32> = nodes.iter().map(|n| self.find(*n)).collect();
        roots.sort_unstable();
        roots.dedup();
        let root = roots[0];
        for r in &roots[1..] {
            let mine = std::mem::take(&mut self.members[*r as usize]);
            let extra = std::mem::take(&mut self.extra[*r as usize]);
            self.parent[*r as usize] = root;
            self.members[root as usize].push(*r);
            self.members[root as usize].extend(mine);
            self.extra[root as usize].extend(extra);
        }
        root
    }

    /// Adds the edge `from -> to` (both nodes of the graph).
    pub(super) fn add_edge(&mut self, from: u32, to: u32) {
        let f = self.find(from);
        self.extra[f as usize].push(to);
    }

    /// Marks every node reachable from `starts` by one or more edges, and returns whether the
    /// search stayed within `limit` more edges. The starts themselves are marked only when
    /// another start (or one of them through a cycle) reaches them.
    pub(super) fn search(&mut self, g: &ModGraph, starts: &[u32], limit: u64) -> bool {
        self.now += 1;
        let stop = self.work.saturating_add(limit);
        let mut stack: Vec<u32> = starts.iter().map(|s| self.find(*s)).collect();
        stack.sort_unstable();
        stack.dedup();
        while let Some(r) = stack.pop() {
            let mut succ: Vec<u32> = Vec::new();
            let mut nodes: Vec<u32> = vec![r];
            nodes.extend(self.members[r as usize].iter().copied());
            for n in nodes {
                for (u, _) in &g.users[n as usize] {
                    if g.passes(*u) {
                        succ.push(*u);
                    }
                }
                succ.extend(self.extra[n as usize].iter().copied());
            }
            self.work += succ.len() as u64 + 1;
            if self.work > stop {
                return false;
            }
            for u in succ {
                let ur = self.find(u);
                if self.stamp[ur as usize] != self.now {
                    self.stamp[ur as usize] = self.now;
                    stack.push(ur);
                }
            }
        }
        true
    }

    /// Whether the last search marked the node `n`.
    pub(super) fn marked(&mut self, n: u32) -> bool {
        let r = self.find(n);
        self.stamp[r as usize] == self.now
    }
}
