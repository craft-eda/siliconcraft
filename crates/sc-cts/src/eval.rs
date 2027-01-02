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
//!
//! A model that times stages as the timer does ([`DelayModel::stage`]) replaces all of this per
//! stage: the pins of the stage leaves at their points, the driver (a buffer, or the driver of
//! the root pin, [`Built::root_drive`], whose delay then counts in every latency), and per edge
//! the input slew at the driver; the arrival of a leaf is the arrival at the driver's input
//! plus the driver's delay and the wire delay to the leaf, on each edge, and its slew the one
//! the stage gives there. The planned topology is then not timed: a point of it has the time
//! and slew of its driver's output.

use crate::build::{Built, NodeKind, Sink};
use crate::dme::NONE;
use crate::model::{DelayModel, Drive};
use sc_buffer::StageSink;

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
    /// The arrival in ps on the falling edge (the rising one for a model without edges).
    pub fall: Vec<f64>,
    /// The slew in ps at the node on the falling edge.
    pub fall_slew: Vec<f64>,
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
    if let Some(t) = timed(b, sinks, m, &up, &drv, &leaves) {
        return t;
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
        fall: arr.clone(),
        fall_slew: slew.clone(),
        arrival: arr,
        slew,
        load,
        up,
    }
}

/// The times of `b` under a model that times its stages ([`DelayModel::stage`]); `None` for a
/// model that does not. `up` is the capacitance of each node toward its parent, `drv` the
/// driver of each node's stage and `leaves` the stage leaves of each driver, in node order.
///
/// The stages are timed by depth (the root's first, then those of the buffers it drives, and
/// so on), the stages of one depth in parallel, each from the slews its driver's stage left at
/// its input; the results are placed in node order. Memory: the details of one depth.
fn timed(
    b: &Built,
    sinks: &[Sink],
    m: &dyn DelayModel,
    up: &[f64],
    drv: &[usize],
    leaves: &[Vec<usize>],
) -> Option<NodeTimes> {
    let n = b.nodes.len();
    let mut arr = [vec![0.0; n], vec![0.0; n]];
    let mut slew = [vec![0.0; n], vec![0.0; n]];
    let mut load = vec![0.0; n];
    // The time and slew at each driver's output, for the points of its stage.
    let mut out = [vec![0.0; n], vec![0.0; n]];
    let mut out_slew = [vec![0.0; n], vec![0.0; n]];
    // The depth of each driver's stage; parents come before children.
    let mut depth = vec![0usize; n];
    let mut by_depth: Vec<Vec<usize>> = Vec::new();
    for d in 0..n {
        match b.nodes[d].kind {
            NodeKind::Root => {}
            NodeKind::Buffer(_) => depth[d] = depth[drv[d]] + 1,
            NodeKind::Steiner | NodeKind::Sink(_) => continue,
        }
        if leaves[d].is_empty() {
            continue;
        }
        if by_depth.len() <= depth[d] {
            by_depth.resize(depth[d] + 1, Vec::new());
        }
        by_depth[depth[d]].push(d);
    }
    for (e, s) in [b.root_slew_ps, b.root_fall_slew_ps]
        .into_iter()
        .enumerate()
    {
        slew[e][0] = s;
    }
    let pins_of = |d: usize| -> Vec<StageSink> {
        leaves[d]
            .iter()
            .map(|&j| {
                let pin = match b.nodes[j].kind {
                    NodeKind::Sink(s) => sinks.get(s as usize).and_then(|k| k.pin),
                    NodeKind::Buffer(c) => m.cells()[usize::from(c)].in_pin,
                    NodeKind::Root | NodeKind::Steiner => None,
                };
                StageSink {
                    at: b.nodes[j].at,
                    cap_ff: up[j],
                    pin,
                }
            })
            .collect()
    };
    for ds in &by_depth {
        let got = craft_kernel::map_range(ds.len(), |q| {
            let d = ds[q];
            let drive = match b.nodes[d].kind {
                NodeKind::Buffer(c) => Drive::Cell(usize::from(c)),
                _ => Drive::Root(b.root_drive),
            };
            m.stage(drive, b.nodes[d].at, &pins_of(d), [slew[0][d], slew[1][d]])
        });
        for (&d, t) in ds.iter().zip(got) {
            let t = t?;
            load[d] = t.load_ff[0];
            for e in 0..2 {
                out[e][d] = arr[e][d] + t.delay_ps[e];
                out_slew[e][d] = t.out_slew_ps[e];
                for (k, &j) in leaves[d].iter().enumerate() {
                    let w = t.sink[e].get(k);
                    arr[e][j] = out[e][d] + w.map_or(f64::NAN, |w| w.delay_ps);
                    slew[e][j] = w.map_or(f64::NAN, |w| w.slew_ps);
                }
            }
        }
    }
    // A point of the planned topology has its driver's output time and slew.
    for d in 1..n {
        if matches!(b.nodes[d].kind, NodeKind::Steiner) {
            let p = drv[d];
            for e in 0..2 {
                arr[e][d] = out[e][p];
                slew[e][d] = out_slew[e][p];
            }
        }
    }
    let [rise, fall] = arr;
    let [rise_slew, fall_slew] = slew;
    Some(NodeTimes {
        arrival: rise,
        slew: rise_slew,
        load,
        up: up.to_vec(),
        fall,
        fall_slew,
    })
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
            let s = t.slew[i].max(t.fall_slew[i]);
            ev.worst_slew_ps = ev.worst_slew_ps.max(s);
            if s > max_slew_ps {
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
