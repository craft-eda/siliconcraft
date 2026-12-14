//! The sinks behind each pin of an expanded scope, read off the hierarchy before its borders
//! are joined.
//!
//! A pin of a scope is the crossing of a net at the border. What is behind it is what the
//! hierarchy reaches from the border: for an input of the scope everything below it, for an
//! output everything the net of the parent reaches (its cells, the inputs of the instances on
//! it, and above the scope the ports of the parent), never the other net of a scope that has
//! two ports on one net. The same walk gives the far side of a pin in a hierarchy that stays
//! (`sc_timing::source::netlist`); a flat net cannot tell the two apart.
//!
//! Global nets are numbered as in `flatten`: the net base of the scope plus the position of
//! the net in its module.

use std::collections::BTreeMap;

use crate::csr::Csr;

/// A pin of a cell that is not expanded: the scope it is in, its instance and its pin row.
#[derive(Clone, Copy, Debug)]
pub(super) struct Leaf {
    pub scope: u32,
    pub inst: u32,
    pub pin: u32,
}

/// A sink: a pin of a cell, or a port of the top module (row in the port table).
#[derive(Clone, Copy, Debug)]
pub(super) enum Sink {
    Leaf(Leaf),
    Port(u32),
}

/// What an instance pin joins: the net of the parent, the net of the module and the direction
/// of the port.
#[derive(Clone, Copy, Debug)]
pub(super) struct Edge {
    pub outer: u32,
    pub inner: u32,
    pub input: bool,
    pub output: bool,
    /// The scope of the instance and the row of its pin. A module used twice has one instance
    /// row for both scopes, so the scope tells the two pins apart.
    pub scope: u32,
    pub pin: u32,
}

#[derive(Clone, Copy)]
struct Down {
    inner: u32,
    output: bool,
    /// The index of the edge.
    edge: u32,
}

#[derive(Clone, Copy)]
struct Up {
    outer: u32,
    /// The index of the edge.
    edge: u32,
}

/// The nets of the hierarchy with what is on them.
pub(super) struct Graph {
    /// The cell pins on a net.
    leaf: Csr<Leaf>,
    /// The instance pins on a net, with the net of the module behind them.
    downs: Csr<Down>,
    /// The instance pins that a net of a module leaves by, by the net of the module.
    ups: Csr<Up>,
    /// The ports of the top module that leave a net (`output` and `inout`).
    ports: Csr<u32>,
    edges: Vec<Edge>,
    edge_of: BTreeMap<(u32, u32), u32>,
    stamp: Vec<u32>,
    now: u32,
}

impl Graph {
    /// `total` nets; the cell pins by net; the instance pins; the ports of the top module that
    /// are not inputs, by net.
    pub(super) fn new(
        total: usize,
        leaves: &[(u32, Leaf)],
        edges: &[Edge],
        top_ports: &[(u32, u32)],
    ) -> Graph {
        let leaf = Csr::from_pairs(total, || leaves.iter().map(|&(g, l)| (g as usize, l)));
        let downs = Csr::from_pairs(total, || {
            (0_u32..).zip(edges).map(|(k, e)| {
                (
                    e.outer as usize,
                    Down {
                        inner: e.inner,
                        output: !e.input && e.output,
                        edge: k,
                    },
                )
            })
        });
        let ups = Csr::from_pairs(total, || {
            (0_u32..)
                .zip(edges)
                .filter(|(_, e)| e.output)
                .map(|(k, e)| {
                    (
                        e.inner as usize,
                        Up {
                            outer: e.outer,
                            edge: k,
                        },
                    )
                })
        });
        let ports = Csr::from_pairs(total, || top_ports.iter().map(|&(g, p)| (g as usize, p)));
        Graph {
            leaf,
            downs,
            ups,
            ports,
            edges: edges.to_vec(),
            edge_of: (0_u32..)
                .zip(edges)
                .map(|(k, e)| ((e.scope, e.pin), k))
                .collect(),
            stamp: vec![0; total],
            now: 0,
        }
    }

    /// The sinks behind the pin row `pin` of an instance: what is below an input, what the net
    /// of the parent reaches for an output, both for an inout. A pin that joins nothing has none.
    pub(super) fn behind(&mut self, scope: u32, pin: u32) -> Vec<Sink> {
        let mut out = Vec::new();
        let Some(&k) = self.edge_of.get(&(scope, pin)) else {
            return out;
        };
        let e = self.edges[k as usize];
        self.now += 1;
        if e.input {
            self.down(e.inner, &mut out);
        }
        if e.output {
            self.up(e.outer, Some(k), &mut out);
        }
        out
    }

    /// The sinks below the pin row `pin` of an instance: what an input or inout port of it
    /// reaches inside the module, none for an output.
    pub(super) fn below(&mut self, scope: u32, pin: u32) -> Vec<Sink> {
        let mut out = Vec::new();
        if let Some(&k) = self.edge_of.get(&(scope, pin))
            && self.edges[k as usize].input
        {
            self.now += 1;
            self.down(self.edges[k as usize].inner, &mut out);
        }
        out
    }

    /// What the net `net` reaches inside its module: its cell pins, and into the instances on
    /// it by their input pins.
    fn down(&mut self, net: u32, out: &mut Vec<Sink>) {
        if std::mem::replace(&mut self.stamp[net as usize], self.now) == self.now {
            return;
        }
        out.extend(self.leaf.row(net as usize).iter().map(|&l| Sink::Leaf(l)));
        for k in self.downs.offsets[net as usize]..self.downs.offsets[net as usize + 1] {
            let d = self.downs.items[k as usize];
            if !d.output {
                self.down(d.inner, out);
            }
        }
    }

    /// What the net `net` reaches from its module outwards: its cell pins, the instances on it
    /// by their input pins (`skip` is the pin that was left by), the ports of the top module,
    /// and the net the instance of the module has on a port of the module.
    fn up(&mut self, net: u32, skip: Option<u32>, out: &mut Vec<Sink>) {
        if std::mem::replace(&mut self.stamp[net as usize], self.now) == self.now {
            return;
        }
        out.extend(self.leaf.row(net as usize).iter().map(|&l| Sink::Leaf(l)));
        for k in self.downs.offsets[net as usize]..self.downs.offsets[net as usize + 1] {
            let d = self.downs.items[k as usize];
            if Some(d.edge) != skip && !d.output {
                self.down(d.inner, out);
            }
        }
        out.extend(self.ports.row(net as usize).iter().map(|&p| Sink::Port(p)));
        for k in self.ups.offsets[net as usize]..self.ups.offsets[net as usize + 1] {
            let u = self.ups.items[k as usize];
            self.up(u.outer, Some(u.edge), out);
        }
    }
}
