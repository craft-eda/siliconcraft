//! A placed netlist in the sizing model: cells with a size, nets with the RC tree of their wire,
//! and the timing of the whole in one of the two models.
//!
//! Arrival times are per edge, `[rise, fall]`, in ps; capacitances in fF; resistances in kOhm.
//! The delay of a net is the Elmore delay of its tree with the pin capacitances of the sinks at
//! their nodes; the driver sees the total capacitance and the slew is not degraded by the wire
//! (both optimistic, see `AGENTS.md`). A cell stage takes the largest arrival over its arcs.

use std::collections::VecDeque;

use sc_api::diag::Diagnostic;
use sc_db::library::{ArcKind, Sense};

use crate::codes::TIMING_LOOP;
use crate::group::{Group, Model};

/// No pin, cell or net.
pub const NONE: u32 = u32::MAX;

/// A cell of the network.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// The index of its [`Group`].
    pub group: u32,
    /// The index of its current size in the group.
    pub size: u32,
    /// The pin of the network for each pin of the master, [`NONE`] for a pin not in it.
    pub pins: Vec<u32>,
}

/// A pin of the network.
#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    /// The cell, [`NONE`] for a port.
    pub cell: u32,
    /// The pin of the master (0 for a port).
    pub pin: u16,
    /// The fixed load of a port in fF (0 for a cell pin).
    pub port_load_ff: f64,
}

/// The RC tree of a net: node 0 is the driver.
#[derive(Clone, Debug, PartialEq)]
pub struct Wire {
    /// The parent of each node, 0 for the root.
    pub parent: Vec<u32>,
    /// The resistance in kOhm from the parent to the node, 0 for the root.
    pub r: Vec<f64>,
    /// The wire capacitance in fF at the node, without pins.
    pub c: Vec<f64>,
    /// The node of the driver (entry 0) and then of each sink, in sink order.
    pub node: Vec<u32>,
}

impl Wire {
    /// A wire with no resistance and `c_ff` of capacitance for a driver and `sinks` sinks.
    #[must_use]
    pub fn lumped(c_ff: f64, sinks: usize) -> Wire {
        Wire {
            parent: vec![0],
            r: vec![0.0],
            c: vec![c_ff],
            node: vec![0; sinks + 1],
        }
    }

    /// The total capacitance seen by the driver and the Elmore delay to each sink, with
    /// `sink_caps[k]` of pin capacitance at the node of sink `k`.
    #[must_use]
    pub fn elmore(&self, sink_caps: &[f64]) -> (f64, Vec<f64>) {
        let n = self.parent.len();
        let mut cap = self.c.clone();
        for (k, &c) in sink_caps.iter().enumerate() {
            cap[self.node[k + 1] as usize] += c;
        }
        let mut kids: Vec<Vec<u32>> = vec![Vec::new(); n];
        for i in 1..n {
            kids[self.parent[i] as usize].push(i as u32);
        }
        let mut order = Vec::with_capacity(n);
        let mut stack = vec![0_u32];
        while let Some(v) = stack.pop() {
            order.push(v as usize);
            stack.extend(kids[v as usize].iter().rev());
        }
        let mut sub = cap;
        for &v in order.iter().rev() {
            if v != 0 {
                let p = self.parent[v] as usize;
                sub[p] += sub[v];
            }
        }
        let mut delay = vec![0.0; n];
        for &v in &order {
            if v != 0 {
                delay[v] = delay[self.parent[v] as usize] + self.r[v] * sub[v];
            }
        }
        (
            sub[0],
            (0..sink_caps.len())
                .map(|k| delay[self.node[k + 1] as usize])
                .collect(),
        )
    }
}

/// A net: its driver pin, its sink pins and the wire between them.
#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    /// The driver pin.
    pub driver: u32,
    /// The sink pins, in the order of the wire's sink nodes.
    pub sinks: Vec<u32>,
    /// The wire.
    pub wire: Wire,
}

/// The arrival and slew at a pin that the model takes as given: an input port.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source {
    /// The pin.
    pub pin: u32,
    /// The arrival per edge in ps.
    pub arrival: [f64; 2],
    /// The slew per edge in ps.
    pub slew: [f64; 2],
}

/// The values of the pins of a network, NaN where there is none.
#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    /// The arrival per pin and edge in ps.
    pub arrival: Vec<[f64; 2]>,
    /// The slew per pin and edge in ps.
    pub slew: Vec<[f64; 2]>,
}

/// The load of each net as its driver sees it and the Elmore delay to each sink.
pub type Loads = Vec<(f64, Vec<f64>)>;

/// A netlist in the sizing model.
#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    /// The size groups.
    pub groups: Vec<Group>,
    /// The cells.
    pub cells: Vec<Cell>,
    /// The pins.
    pub pins: Vec<Pin>,
    /// The nets.
    pub nets: Vec<Net>,
    /// The given arrivals.
    pub sources: Vec<Source>,
}

fn max_nan(a: f64, b: f64) -> f64 {
    if a.is_nan() || b > a { b } else { a }
}

impl Network {
    /// The current size index of each cell.
    #[must_use]
    pub fn sizes(&self) -> Vec<u32> {
        self.cells.iter().map(|c| c.size).collect()
    }

    fn x(&self, sizes: &[u32], cell: u32) -> f64 {
        let c = &self.cells[cell as usize];
        self.groups[c.group as usize].x[sizes[cell as usize] as usize]
    }

    /// The capacitance of pin `p` in fF in model `m`: `c_pin * x` for a cell pin, the load of a
    /// port.
    #[must_use]
    pub fn pin_cap_ff(&self, m: Model, sizes: &[u32], p: u32) -> f64 {
        let pin = &self.pins[p as usize];
        if pin.cell == NONE {
            return pin.port_load_ff;
        }
        let c = &self.cells[pin.cell as usize];
        self.groups[c.group as usize].pin_cap[m.idx()][usize::from(pin.pin)]
            * self.x(sizes, pin.cell)
    }

    /// The load of every net and the wire delay to every sink.
    #[must_use]
    pub fn loads(&self, m: Model, sizes: &[u32]) -> Loads {
        self.nets
            .iter()
            .map(|n| {
                let caps: Vec<f64> = n
                    .sinks
                    .iter()
                    .map(|&s| self.pin_cap_ff(m, sizes, s))
                    .collect();
                n.wire.elmore(&caps)
            })
            .collect()
    }

    /// The arrival and slew per edge at the output pin of `cell` (master pin `out`) with load
    /// `c_ff`, from the values of its input pins that `input` gives (`None` for a pin with no
    /// value). Arcs of a clock edge launch at time 0 with slew 0.
    #[must_use]
    pub fn eval_out(
        &self,
        m: Model,
        sizes: &[u32],
        cell: u32,
        out: u16,
        c_ff: f64,
        input: &dyn Fn(u32) -> Option<([f64; 2], [f64; 2])>,
    ) -> ([f64; 2], [f64; 2]) {
        let cl = &self.cells[cell as usize];
        let g = &self.groups[cl.group as usize];
        let x = self.x(sizes, cell);
        let mut arr = [f64::NAN; 2];
        let mut slew = [f64::NAN; 2];
        for a in g.arcs.iter().filter(|a| a.to == out) {
            for (ro, e) in a.edge.iter().enumerate() {
                let Some(e) = e else { continue };
                let mut one = |a_in: f64, s_in: f64| {
                    if a_in.is_nan() {
                        return;
                    }
                    arr[ro] = max_nan(arr[ro], a_in + e.delay_ps(m, s_in, c_ff, x));
                    slew[ro] = max_nan(slew[ro], e.slew_ps(m, s_in, c_ff, x));
                };
                match a.kind {
                    ArcKind::RisingEdge | ArcKind::FallingEdge => one(0.0, 0.0),
                    _ => {
                        let p = cl.pins.get(usize::from(a.from)).copied().unwrap_or(NONE);
                        if p == NONE {
                            continue;
                        }
                        let Some((ia, is)) = input(p) else { continue };
                        let edges: &[usize] = match a.sense {
                            Sense::Positive => &[ro][..],
                            Sense::Negative => &[1 - ro][..],
                            Sense::Non => &[0, 1][..],
                        };
                        for &ie in edges {
                            one(ia[ie], is[ie]);
                        }
                    }
                }
            }
        }
        (arr, slew)
    }

    /// The output pins the model drives: the driver pins of the nets that are pins of a cell.
    fn driven_by_cell(&self, p: u32) -> bool {
        self.pins[p as usize].cell != NONE
    }

    /// The times of every pin in model `m` for `sizes`. Serial: one pass in topological order
    /// over all pins, a bench-time cost of one pass per model; a solver slice splits by cone.
    ///
    /// # Errors
    /// `SIZ0005` when the pins have a cycle.
    pub fn time(&self, m: Model, sizes: &[u32]) -> Result<Timing, Diagnostic> {
        let n = self.pins.len();
        let loads = self.loads(m, sizes);
        let mut sink_of = vec![(NONE, 0_u32); n];
        let mut net_of = vec![NONE; n];
        let mut indeg = vec![0_u32; n];
        let mut succ: Vec<Vec<u32>> = vec![Vec::new(); n];
        for (ni, net) in self.nets.iter().enumerate() {
            net_of[net.driver as usize] = ni as u32;
            for (k, &s) in net.sinks.iter().enumerate() {
                sink_of[s as usize] = (ni as u32, k as u32);
                succ[net.driver as usize].push(s);
                indeg[s as usize] += 1;
            }
        }
        for cl in &self.cells {
            let g = &self.groups[cl.group as usize];
            for a in &g.arcs {
                if matches!(a.kind, ArcKind::RisingEdge | ArcKind::FallingEdge) {
                    continue;
                }
                let (f, t) = (
                    cl.pins.get(usize::from(a.from)).copied().unwrap_or(NONE),
                    cl.pins.get(usize::from(a.to)).copied().unwrap_or(NONE),
                );
                if f != NONE && t != NONE && !succ[f as usize].contains(&t) {
                    succ[f as usize].push(t);
                    indeg[t as usize] += 1;
                }
            }
        }
        let mut q: VecDeque<u32> = (0..n as u32).filter(|&p| indeg[p as usize] == 0).collect();
        let mut out = Timing {
            arrival: vec![[f64::NAN; 2]; n],
            slew: vec![[f64::NAN; 2]; n],
        };
        for s in &self.sources {
            out.arrival[s.pin as usize] = s.arrival;
            out.slew[s.pin as usize] = s.slew;
        }
        let mut done = 0;
        while let Some(p) = q.pop_front() {
            done += 1;
            let pi = p as usize;
            let (ni, k) = sink_of[pi];
            if ni != NONE {
                let net = &self.nets[ni as usize];
                let d = net.driver as usize;
                let w = loads[ni as usize].1[k as usize];
                out.arrival[pi] = [out.arrival[d][0] + w, out.arrival[d][1] + w];
                out.slew[pi] = out.slew[d];
            } else if net_of[pi] != NONE && self.driven_by_cell(p) {
                let pin = &self.pins[pi];
                let c = loads[net_of[pi] as usize].0;
                let (a, s) = self.eval_out(m, sizes, pin.cell, pin.pin, c, &|i| {
                    Some((out.arrival[i as usize], out.slew[i as usize]))
                });
                out.arrival[pi] = a;
                out.slew[pi] = s;
            }
            for &s in &succ[pi] {
                indeg[s as usize] -= 1;
                if indeg[s as usize] == 0 {
                    q.push_back(s);
                }
            }
        }
        if done != n {
            return Err(Diagnostic::new(
                TIMING_LOOP,
                format!("{} of {n} pins are on or behind a timing loop", n - done),
            ));
        }
        Ok(out)
    }
}
