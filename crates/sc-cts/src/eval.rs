//! The Elmore evaluation of a built tree: per-sink latency, skew, slews and loads, on the
//! planned wires and the delay model. It reads only the built nodes, never the arena of the
//! builder, so it checks the builder.
//!
//! A stage is a driver (the root pin or a buffer) and the wires and nodes down to the next
//! buffers and sinks. The load of a stage is its wire and the input capacitances of its leaves.
//! A node's Elmore delay is its parent's plus `r l (c l / 2 + C)`, with `C` the capacitance
//! below the node within its stage \[@elmore48\]. A buffer adds its delay at its load; the root
//! pin adds none (its drive is not the builder's). The slew at a stage leaf is the driver slew
//! plus the slew of the wire ([`DelayModel::wire_slew`]); the root stage has the slew of the root
//! pin ([`Built::root_slew_ps`]). A buffer's delay and output slew are read at the slew at its
//! input ([`DelayModel::delay_at`]), so the slews pass down the tree stage by stage.

use crate::build::{Built, NodeKind, Sink};
use crate::dme::NONE;
use crate::model::DelayModel;

/// The figures of a built tree under the model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Evaluation {
    /// The latency of each sink in ps, from the root pin, with its offset.
    pub latency: Vec<f64>,
    /// The smallest latency in ps.
    pub min_ps: f64,
    /// The largest latency in ps.
    pub max_ps: f64,
    /// The times each sink is reached: 1 in a valid tree.
    pub reached: Vec<u32>,
    /// The largest slew at a stage leaf in ps.
    pub worst_slew_ps: f64,
    /// Stage leaves above the slew limit.
    pub slew_over: u32,
    /// Buffers above their capacitance limit.
    pub cap_over: u32,
    /// The planned wire in database units.
    pub wire_dbu: i64,
    /// The detour part of it.
    pub detour_dbu: i64,
    /// Buffers.
    pub buffers: u32,
    /// The area of the buffers in um^2.
    pub area_um2: f64,
}

impl Evaluation {
    /// The largest minus the smallest latency.
    #[must_use]
    pub fn skew_ps(&self) -> f64 {
        self.max_ps - self.min_ps
    }
}

/// The times of every node of a built tree under the model: the arrival at the node (its input
/// pin for a buffer or a sink), the slew there, and for a driver the load of its stage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeTimes {
    /// The arrival in ps from the root pin.
    pub arrival: Vec<f64>,
    /// The slew in ps at the node.
    pub slew: Vec<f64>,
    /// The load of the stage a driver (the root or a buffer) drives, in fF; 0 for other nodes.
    pub load: Vec<f64>,
    /// The capacitance a node shows to its parent, in fF.
    pub up: Vec<f64>,
}

/// The times of every node of `b` with its `sinks` under `m` (one pass down, one up).
#[must_use]
pub fn node_times(b: &Built, sinks: &[Sink], m: &dyn DelayModel) -> NodeTimes {
    let n = b.nodes.len();
    let w = m.wire();
    // The capacitance a node shows to its parent (`up`) and, for a driver, the load of its
    // stage (`load`). Children come after parents, so one pass from the end sums them.
    let mut up = vec![0.0; n];
    let mut load = vec![0.0; n];
    for i in (0..n).rev() {
        let v = &b.nodes[i];
        let own = match v.kind {
            NodeKind::Sink(s) => sinks.get(s as usize).map_or(0.0, |k| k.cap_ff),
            NodeKind::Buffer(c) => m.cells()[usize::from(c)].in_cap_ff,
            NodeKind::Root | NodeKind::Steiner => 0.0,
        };
        up[i] = match v.kind {
            NodeKind::Buffer(_) | NodeKind::Sink(_) => own,
            NodeKind::Root | NodeKind::Steiner => load[i],
        };
        if v.parent != NONE {
            load[v.parent as usize] += up[i] + w.cap(v.wire_dbu);
        }
    }
    // A model that knows the built wire replaces the planned wire of each buffer stage by it:
    // the pins of the stage leaves and the wire of their Steiner tree from the buffer.
    let mut drv = vec![0usize; n];
    let mut leaves: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 1..n {
        let p = b.nodes[i].parent as usize;
        drv[i] = if is_driver(b, p) { p } else { drv[p] };
        if matches!(b.nodes[i].kind, NodeKind::Buffer(_) | NodeKind::Sink(_)) {
            leaves[drv[i]].push(i);
        }
    }
    for (d, ls) in leaves.iter().enumerate() {
        if !matches!(b.nodes[d].kind, NodeKind::Buffer(_)) || ls.is_empty() {
            continue;
        }
        let pts: Vec<_> = ls.iter().map(|&j| b.nodes[j].at).collect();
        if let Some(len) = m.stage_wire(b.nodes[d].at, &pts) {
            // Two cells cannot share a point: a buffer and the one leaf it drives are at least
            // its width apart once placed.
            let len = match (b.nodes[d].kind, ls.len()) {
                (NodeKind::Buffer(c), 1) => len.max(m.cells()[usize::from(c)].width_dbu),
                _ => len,
            };
            load[d] = ls.iter().map(|&j| up[j]).sum::<f64>() + w.cap(len);
        }
    }
    // Arrival at each node's input, the time its stage starts (driver output), the driver slew
    // and the wire Elmore delay since the stage start.
    let mut arr = vec![0.0; n];
    let mut start = vec![0.0; n];
    let mut dslew = vec![0.0; n];
    let mut wel = vec![0.0; n];
    let mut slew = vec![0.0; n];
    for i in 0..n {
        let v = b.nodes[i];
        if v.parent != NONE {
            let p = v.parent as usize;
            let d = w.elmore(v.wire_dbu, up[i]);
            arr[i] = start[p] + d;
            wel[i] = if is_driver(b, p) { d } else { wel[p] + d };
            dslew[i] = dslew[p];
        }
        // The slew at the input of a stage leaf: the driver slew plus that of the wire.
        let in_slew = dslew[i] + m.wire_slew(wel[i]);
        slew[i] = in_slew;
        match v.kind {
            NodeKind::Root => {
                start[i] = 0.0;
                dslew[i] = b.root_slew_ps;
                slew[i] = b.root_slew_ps;
            }
            NodeKind::Buffer(c) => {
                start[i] = arr[i] + m.delay_at(usize::from(c), load[i], in_slew);
                dslew[i] = m.slew_at(usize::from(c), load[i], in_slew);
            }
            NodeKind::Steiner | NodeKind::Sink(_) => start[i] = arr[i],
        }
    }
    NodeTimes {
        arrival: arr,
        slew,
        load,
        up,
    }
}

/// Evaluates `b` for its `sinks` under `m`, with slew limit `max_slew_ps`.
#[must_use]
pub fn evaluate(b: &Built, sinks: &[Sink], m: &dyn DelayModel, max_slew_ps: f64) -> Evaluation {
    let t = node_times(b, sinks, m);
    let mut ev = Evaluation {
        latency: vec![f64::NAN; sinks.len()],
        reached: vec![0; sinks.len()],
        min_ps: f64::INFINITY,
        max_ps: f64::NEG_INFINITY,
        ..Evaluation::default()
    };
    for (i, v) in b.nodes.iter().enumerate() {
        ev.wire_dbu += v.wire_dbu;
        ev.detour_dbu += v.detour_dbu;
        if let NodeKind::Buffer(c) = v.kind {
            let c = usize::from(c);
            ev.buffers += 1;
            ev.area_um2 += m.cells()[c].area_um2;
            if t.load[i] > m.cells()[c].max_cap_ff {
                ev.cap_over += 1;
            }
        }
        if v.parent != NONE && matches!(v.kind, NodeKind::Buffer(_) | NodeKind::Sink(_)) {
            ev.worst_slew_ps = ev.worst_slew_ps.max(t.slew[i]);
            if t.slew[i] > max_slew_ps {
                ev.slew_over += 1;
            }
        }
        if let NodeKind::Sink(s) = v.kind
            && let Some(k) = sinks.get(s as usize)
        {
            let l = t.arrival[i] + k.offset_ps;
            ev.latency[s as usize] = l;
            ev.reached[s as usize] += 1;
            ev.min_ps = ev.min_ps.min(l);
            ev.max_ps = ev.max_ps.max(l);
        }
    }
    ev
}

fn is_driver(b: &Built, i: usize) -> bool {
    matches!(b.nodes[i].kind, NodeKind::Root | NodeKind::Buffer(_))
}
