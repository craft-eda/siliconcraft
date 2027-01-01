//! The cone of influence of a set of properties.

use crate::codes::FCT0010;
use crate::{Init, Lit, Ts};
use sc_api::diag::Diagnostic;

/// The properties whose cone is wanted: indices into the safety and justice properties.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Roots {
    /// Safety properties.
    pub safety: Vec<u32>,
    /// Justice properties. They bring the fairness literals with them.
    pub justice: Vec<u32>,
}

/// The nodes that a set of properties depends on, through the next-state literals and the
/// initial literals of registers as well. The assumptions are always roots, so the registers
/// they read are in the cone; so are the fairness literals when a justice property is.
///
/// One sorted list of node ids holds inputs, then registers, then ANDs (the order of the ids),
/// with two offsets, so the three parts are slices. The constant is in no list. The *local
/// index* of a node is its position in [`Cone::nodes`]: dense, from 0.
///
/// Two kinds of number are kept apart by name: *node ids* (`nodes`, `input_nodes`, `reg_nodes`,
/// `and_nodes`) and *indices* among the inputs or the registers of the system
/// (`input_indices`, `reg_indices`: the numbers that `Ts::reg_nexts()[r]` and a trace use).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Cone {
    nodes: Vec<u32>,
    n_inputs: usize,
    n_regs: usize,
    /// The node id of register 0.
    first_reg: u32,
    examined: usize,
}

impl Cone {
    /// The cone of `roots` and of the assumptions, with a work space of its own. To make many
    /// cones of one system use one [`ConeWork`].
    ///
    /// # Errors
    ///
    /// `FCT0010` when a property of `roots` does not exist.
    pub fn of(ts: &Ts, roots: &Roots) -> Result<Cone, Diagnostic> {
        ConeWork::new(ts).cone(ts, roots)
    }

    /// The input, register and AND nodes of the cone, sorted by id (no constant).
    #[must_use]
    pub fn nodes(&self) -> &[u32] {
        &self.nodes
    }

    /// The input nodes, sorted.
    #[must_use]
    pub fn input_nodes(&self) -> &[u32] {
        &self.nodes[..self.n_inputs]
    }

    /// The register nodes, sorted.
    #[must_use]
    pub fn reg_nodes(&self) -> &[u32] {
        &self.nodes[self.n_inputs..self.n_inputs + self.n_regs]
    }

    /// The AND nodes, sorted: a topological order.
    #[must_use]
    pub fn and_nodes(&self) -> &[u32] {
        &self.nodes[self.n_inputs + self.n_regs..]
    }

    /// The indices of the inputs of the cone among the inputs of the system, ascending.
    pub fn input_indices(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.input_nodes().iter().map(|&n| n - 1)
    }

    /// The indices of the registers of the cone among the registers of the system, ascending.
    pub fn reg_indices(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        let first = self.first_reg;
        self.reg_nodes().iter().map(move |&n| n - first)
    }

    /// The local index of `node`: its position in [`Cone::nodes`], by binary search. A
    /// [`ConeWork`] answers for its last cone in constant time ([`ConeWork::local`]).
    #[must_use]
    pub fn local(&self, node: u32) -> Option<u32> {
        self.nodes.binary_search(&node).ok().map(|p| p as u32)
    }

    /// The number of nodes in the cone.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the cone is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// How many nodes the walk expanded: the size of the cone, whatever the design.
    #[must_use]
    pub fn examined(&self) -> usize {
        self.examined
    }
}

/// The work space for cones of one system: a stamp for each node and a local index for each
/// stamped node, both kept between calls, so a cone costs its own size and one system costs two
/// arrays once. The cone of the assumptions is computed on the first use and kept: every cone
/// starts from it.
///
/// Use one work space for one system. It is not shared between threads (`&mut`).
#[derive(Clone, Debug, Default)]
pub struct ConeWork {
    stamp: Vec<u32>,
    local: Vec<u32>,
    epoch: u32,
    stack: Vec<u32>,
    /// The nodes of the cone of the assumptions (unsorted), once computed.
    fixed: Option<Vec<u32>>,
}

impl ConeWork {
    /// A work space for `ts`: two arrays of one entry per node.
    #[must_use]
    pub fn new(ts: &Ts) -> ConeWork {
        let n = ts.num_nodes() as usize;
        ConeWork {
            stamp: vec![0; n],
            local: vec![0; n],
            ..ConeWork::default()
        }
    }

    fn next_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.stamp.fill(0);
            self.epoch = 1;
        }
    }

    /// Marks and collects everything reachable from `self.stack` that is not marked yet.
    fn walk(&mut self, ts: &Ts, out: &mut Vec<u32>) {
        let first_reg = 1 + ts.num_inputs;
        let first_and = first_reg + ts.num_regs();
        while let Some(n) = self.stack.pop() {
            if n == 0 || self.stamp[n as usize] == self.epoch {
                continue;
            }
            self.stamp[n as usize] = self.epoch;
            out.push(n);
            if n >= first_and {
                let f = ts.ands[(n - first_and) as usize];
                self.stack.push(f[0].node());
                self.stack.push(f[1].node());
            } else if n >= first_reg {
                let r = (n - first_reg) as usize;
                self.stack.push(ts.reg_next[r].node());
                if let Init::Lit(l) = ts.reg_init[r] {
                    self.stack.push(l.node());
                }
            }
        }
    }

    /// The cone of `roots` and of the assumptions.
    ///
    /// The list is sorted by a sort when the cone is small and by a scan of the stamps when it
    /// is more than a sixteenth of the design, so the cost is the cone or a few passes over one
    /// `u32` per node, whichever is less.
    ///
    /// # Errors
    ///
    /// `FCT0010` when a property of `roots` does not exist.
    pub fn cone(&mut self, ts: &Ts, roots: &Roots) -> Result<Cone, Diagnostic> {
        let n_nodes = ts.num_nodes() as usize;
        if self.stamp.len() != n_nodes {
            *self = ConeWork::new(ts);
        }
        for &k in &roots.safety {
            if k as usize >= ts.safety.len() {
                return Err(Diagnostic::new(FCT0010, format!("no safety property {k}")));
            }
        }
        for &k in &roots.justice {
            if k >= ts.num_justice() {
                return Err(Diagnostic::new(FCT0010, format!("no justice property {k}")));
            }
        }
        if self.fixed.is_none() {
            self.next_epoch();
            let mut fixed = Vec::new();
            self.stack.extend(ts.assumptions.iter().map(|l| l.node()));
            self.walk(ts, &mut fixed);
            self.fixed = Some(fixed);
        }
        self.next_epoch();
        let mut list: Vec<u32> = Vec::new();
        if let Some(fixed) = &self.fixed {
            list.extend_from_slice(fixed);
            for &n in fixed {
                self.stamp[n as usize] = self.epoch;
            }
        }
        let push = |stack: &mut Vec<u32>, l: Lit| stack.push(l.node());
        for &k in &roots.safety {
            push(&mut self.stack, ts.safety[k as usize]);
        }
        for &k in &roots.justice {
            for &l in ts.justice(k).unwrap_or(&[]) {
                push(&mut self.stack, l);
            }
        }
        if !roots.justice.is_empty() {
            for &l in &ts.fairness {
                push(&mut self.stack, l);
            }
        }
        self.walk(ts, &mut list);
        let examined = list.len();
        if list.len() > n_nodes / 16 {
            list.clear();
            for n in 1..n_nodes {
                if self.stamp[n] == self.epoch {
                    list.push(n as u32);
                }
            }
        } else {
            list.sort_unstable();
        }
        for (i, &n) in list.iter().enumerate() {
            self.local[n as usize] = i as u32;
        }
        let first_reg = 1 + ts.num_inputs;
        let first_and = first_reg + ts.num_regs();
        let n_inputs = list.partition_point(|&n| n < first_reg);
        let n_regs = list.partition_point(|&n| n < first_and) - n_inputs;
        Ok(Cone {
            nodes: list,
            n_inputs,
            n_regs,
            first_reg,
            examined,
        })
    }

    /// The local index of `node` in the last cone made, in constant time; `None` for a node
    /// outside it. Only the last cone is answered: a new call replaces it.
    #[must_use]
    pub fn local(&self, node: u32) -> Option<u32> {
        let n = node as usize;
        (n != 0 && self.stamp.get(n) == Some(&self.epoch)).then(|| self.local[n])
    }
}
