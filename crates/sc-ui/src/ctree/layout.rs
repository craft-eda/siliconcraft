//! The layout of the clock tree timing diagram: where each node of a cut sits.
//!
//! Time runs down the diagram and the horizontal axis is slots: a node that is not opened (a
//! leaf driver or a collapsed subtree) takes a slot (a collapsed subtree three), an open node
//! sits over the middle of its children. The layout holds slot units and times in ps; the camera
//! turns them into pixels. Pure and tested.

use std::collections::HashMap;

use crate::kit::overlay::NodeKind;

use super::wire::{Agg, Cut, CutNode, Edge, Side, Ticks};

/// The width of a collapsed subtree in slots.
pub const COLLAPSED_SLOTS: f32 = 3.0;

/// A node of the diagram.
#[derive(Clone, Debug, PartialEq)]
pub struct LNode {
    /// The node in the tree.
    pub node: u32,
    /// The visible node above it.
    pub parent: Option<u32>,
    /// The glyph.
    pub kind: NodeKind,
    /// The middle of its slot, in slots from the left.
    pub x: f32,
    /// The early arrival in ps for the edge, if the timer has one.
    pub early: Option<f64>,
    /// The late arrival in ps.
    pub late: Option<f64>,
    /// The state of the node in the cut.
    pub state: String,
}

impl LNode {
    /// The arrival of `side`.
    #[must_use]
    pub fn at(&self, side: Side) -> Option<f64> {
        match side {
            Side::Early => self.early,
            Side::Late => self.late,
        }
    }
}

/// A slot of a node that is not opened: a collapsed subtree or the sinks of a leaf driver.
#[derive(Clone, Debug, PartialEq)]
pub struct LSlot {
    /// The node.
    pub node: u32,
    /// The slot from `x0` to `x1` (slots).
    pub x0: f32,
    /// The right end.
    pub x1: f32,
    /// A collapsed subtree (else the sinks of a leaf driver).
    pub collapsed: bool,
    /// The subtree below the node.
    pub agg: Agg,
    /// The quantiles of the direct sinks.
    pub ticks: Option<Ticks>,
}

/// The layout of a cut.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// The nodes in cut order.
    pub nodes: Vec<LNode>,
    /// The slots of the nodes that are not open.
    pub slots: Vec<LSlot>,
    /// The width in slots.
    pub width: f32,
    /// The end of the time axis in ps.
    pub t_end: f64,
    /// The step of the time axis in ps.
    pub t_step: f64,
    /// Where each node is in `nodes`, so a lookup costs one probe, not a walk of the list.
    index: HashMap<u32, usize>,
    /// Where each slot is in `slots`.
    slot_index: HashMap<u32, usize>,
}

/// The glyph of a role.
#[must_use]
pub fn kind_of(role: &str) -> NodeKind {
    match role {
        "gate" => NodeKind::Gate,
        "inverter" => NodeKind::Inverter,
        "root" => NodeKind::Source,
        _ => NodeKind::Buffer,
    }
}

impl Layout {
    /// The node `n` of the layout.
    #[must_use]
    pub fn node(&self, n: u32) -> Option<&LNode> {
        self.index.get(&n).map(|&i| &self.nodes[i])
    }

    /// The slot of node `n`.
    #[cfg(test)]
    #[must_use]
    pub fn slot(&self, n: u32) -> Option<&LSlot> {
        self.slot_index.get(&n).map(|&i| &self.slots[i])
    }
}

/// The nodes of the subtree of `n` in the cut, `n` first.
#[must_use]
pub fn subtree(cut: &Cut, n: u32) -> Vec<u32> {
    // The cut lists a parent before its children, so one pass finds them all.
    let mut inside = vec![n];
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::from([n]);
    for c in &cut.nodes {
        if c.parent.is_some_and(|p| seen.contains(&p)) && seen.insert(c.node) {
            inside.push(c.node);
        }
    }
    inside
}

/// The chain of nodes from the root to `n` in the cut, root first; empty for a node that is not
/// in it.
#[must_use]
pub fn path(cut: &Cut, n: u32) -> Vec<u32> {
    let mut out = vec![n];
    let mut at = n;
    while let Some(p) = cut
        .nodes
        .iter()
        .find(|x| x.node == at)
        .and_then(|x| x.parent)
    {
        out.push(p);
        at = p;
    }
    out.reverse();
    if cut.nodes.iter().any(|x| x.node == n) {
        out
    } else {
        Vec::new()
    }
}

fn arrival(n: &CutNode, side: Side, edge: Edge) -> Option<f64> {
    n.arrival.as_ref().and_then(|a| a.get(side, edge))
}

/// The aggregate a slot stands for. A collapsed subtree is its subtree. The sinks of a node that
/// is not collapsed (a driver, or an open node that drives sinks of its own next to its
/// children) are only its direct sinks: their range is the first and the last of their ticks (the
/// extremes by construction), not that of the subtree below the node, which would put the
/// earliest and the latest sink of the whole tree on the first open node that has sinks.
fn slot_agg(n: &CutNode) -> Agg {
    let Some(t) = n.ticks.as_ref().filter(|_| n.state != "collapsed") else {
        return n.agg.clone();
    };
    let ends = |v: &[f64]| (v.first().copied(), v.last().copied());
    let (e_rise, e_fall) = (ends(&t.early_rise), ends(&t.early_fall));
    let (l_rise, l_fall) = (ends(&t.late_rise), ends(&t.late_fall));
    Agg {
        bbox: n.agg.bbox,
        sinks: t.sinks,
        buffers: 0,
        inverters: 0,
        gates: 0,
        min: super::wire::Arr {
            early_rise: e_rise.0,
            early_fall: e_fall.0,
            late_rise: l_rise.0,
            late_fall: l_fall.0,
        },
        max: super::wire::Arr {
            early_rise: e_rise.1,
            early_fall: e_fall.1,
            late_rise: l_rise.1,
            late_fall: l_fall.1,
        },
    }
}

/// The layout of `cut` for `edge`.
#[must_use]
pub fn layout(cut: &Cut, edge: Edge) -> Layout {
    let mut out = Layout::default();
    if cut.nodes.is_empty() {
        return out;
    }
    let position: HashMap<u32, usize> = cut
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.node, i))
        .collect();
    let index = |n: u32| position.get(&n).copied();
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); cut.nodes.len()];
    for (i, n) in cut.nodes.iter().enumerate() {
        if let Some(p) = n.parent.and_then(index) {
            kids[p].push(i);
        }
    }
    // Slots from the left by a walk that visits children in order; an open node is placed over
    // its children once they are (post order, with an explicit stack).
    let mut x = vec![0.0_f32; cut.nodes.len()];
    let mut slot: Vec<Option<(f32, f32)>> = vec![None; cut.nodes.len()];
    let mut at = 0.0_f32;
    let mut stack: Vec<(usize, bool)> = vec![(0, false)];
    while let Some((i, done)) = stack.pop() {
        let n = &cut.nodes[i];
        let open = n.state == "open" && !kids[i].is_empty();
        if !open {
            let w = if n.state == "collapsed" {
                COLLAPSED_SLOTS
            } else {
                1.0
            };
            slot[i] = Some((at, at + w));
            x[i] = at + w / 2.0;
            at += w;
        } else if done {
            let (a, b) = (kids[i][0], kids[i][kids[i].len() - 1]);
            x[i] = f32::midpoint(x[a], x[b]);
            // The registers the node drives itself are one more slot after its children.
            if n.ticks.is_some() {
                slot[i] = Some((at, at + 1.0));
                at += 1.0;
            }
        } else {
            stack.push((i, true));
            for &c in kids[i].iter().rev() {
                stack.push((c, false));
            }
        }
    }
    out.width = at.max(1.0);
    let mut t_max = 0.0_f64;
    for (i, n) in cut.nodes.iter().enumerate() {
        let (early, late) = (arrival(n, Side::Early, edge), arrival(n, Side::Late, edge));
        for v in [
            early,
            late,
            n.agg.max.get(Side::Late, edge),
            n.agg.max.get(Side::Early, edge),
        ]
        .into_iter()
        .flatten()
        {
            t_max = t_max.max(v);
        }
        if let Some(t) = &n.ticks {
            for side in [Side::Early, Side::Late] {
                for v in t.get(side, edge) {
                    t_max = t_max.max(*v);
                }
            }
        }
        out.index.insert(n.node, out.nodes.len());
        out.nodes.push(LNode {
            node: n.node,
            parent: n.parent,
            kind: kind_of(&n.role),
            x: x[i],
            early,
            late,
            state: n.state.clone(),
        });
        if let Some((x0, x1)) = slot[i]
            && (n.state == "collapsed" || n.ticks.is_some())
        {
            out.slot_index.insert(n.node, out.slots.len());
            out.slots.push(LSlot {
                node: n.node,
                x0,
                x1,
                collapsed: n.state == "collapsed",
                agg: slot_agg(n),
                ticks: n.ticks.clone(),
            });
        }
    }
    let step = crate::kit::axis::nice_step(t_max.max(1.0), 10);
    out.t_step = step;
    out.t_end = (t_max / step).ceil().max(1.0) * step;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(
        n: u32,
        parent: Option<u32>,
        role: &str,
        state: &str,
        late: f64,
        ticks: bool,
    ) -> serde_json::Value {
        json!({
            "node": n, "parent": parent, "role": role, "level": 0, "pin": null, "cell": null,
            "state": state, "children": 0,
            "arrival": {"early_rise": late - 10.0, "early_fall": null, "late_rise": late, "late_fall": null},
            "slew": null,
            "agg": {"sinks": 5, "buffers": 0, "inverters": 0, "gates": 0, "min": {}, "max": {"late_rise": late + 100.0},
                    "bbox": [0, 0, 1, 1]},
            "ticks": if ticks { json!({"sinks": 5, "early_rise": [], "early_fall": [], "late_rise": [late + 50.0], "late_fall": []}) } else { json!(null) }
        })
    }

    fn cut() -> Cut {
        serde_json::from_value(json!({"total": 9, "nodes": [
            node(0, None, "root", "open", 0.0, false),
            node(1, Some(0), "buffer", "open", 100.0, false),
            node(2, Some(0), "buffer", "collapsed", 120.0, false),
            node(3, Some(1), "buffer", "driver", 200.0, true),
            node(4, Some(1), "gate", "driver", 210.0, true),
        ]}))
        .unwrap()
    }

    #[test]
    fn open_nodes_sit_over_their_children_and_a_collapsed_subtree_takes_three_slots() {
        let l = layout(&cut(), Edge::Rise);
        let x = |n: u32| l.node(n).unwrap().x;
        // Two drivers of one slot each, then the collapsed subtree of three.
        assert_eq!((x(3), x(4)), (0.5, 1.5));
        assert_eq!(x(2), 2.0 + COLLAPSED_SLOTS / 2.0);
        assert_eq!(x(1), 1.0);
        assert_eq!(x(0), f32::midpoint(x(1), x(2)));
        assert_eq!(l.width, 5.0);
        let s = l.slot(2).unwrap();
        assert!(s.collapsed);
        assert_eq!((s.x0, s.x1), (2.0, 5.0));
        // A driver's slot has its ticks; an open node has no slot.
        assert!(l.slot(3).unwrap().ticks.is_some());
        assert!(l.slot(1).is_none());
        assert_eq!(l.node(4).unwrap().kind, NodeKind::Gate);
        assert_eq!(l.node(0).unwrap().kind, NodeKind::Source);
    }

    #[test]
    fn the_time_axis_ends_on_a_step_past_the_latest_arrival_or_tick() {
        let l = layout(&cut(), Edge::Rise);
        // The largest value is the aggregate maximum of the collapsed node: 220.
        assert!(l.t_end >= 310.0, "{}", l.t_end);
        assert!(l.t_step > 0.0);
        let k = l.t_end / l.t_step;
        assert!((k - k.round()).abs() < 1e-9);
        assert!(
            l.t_end - l.t_step < 310.0,
            "the axis does not run on past one step"
        );
        assert_eq!(layout(&Cut::default(), Edge::Rise), Layout::default());
    }

    #[test]
    fn the_path_and_the_subtree_follow_the_parents() {
        let c = cut();
        assert_eq!(path(&c, 3), vec![0, 1, 3]);
        assert_eq!(path(&c, 9), Vec::<u32>::new());
        assert_eq!(subtree(&c, 1), vec![1, 3, 4]);
        assert_eq!(subtree(&c, 2), vec![2]);
    }

    /// A node that is open and drives sinks of its own: the slot of those sinks has the range of
    /// its ticks, not of the subtree below the node.
    #[test]
    fn the_sink_slot_of_an_open_node_has_the_range_of_its_own_sinks() {
        let c: Cut = serde_json::from_value(json!({"nodes": [
            {"node": 0, "parent": null, "role": "root", "level": 0, "pin": null, "cell": null,
             "state": "open", "children": 2, "arrival": {"late_rise": 100.0}, "slew": null,
             "agg": {"sinks": 12, "buffers": 1, "inverters": 0, "gates": 0,
                     "min": {"late_rise": 200.0}, "max": {"late_rise": 900.0}},
             "ticks": {"sinks": 2, "early_rise": [300.0, 400.0], "early_fall": [], "late_rise": [300.0, 400.0], "late_fall": []}},
            {"node": 1, "parent": 0, "role": "buffer", "level": 1, "pin": null, "cell": null,
             "state": "collapsed", "children": 1, "arrival": {"late_rise": 150.0}, "slew": null,
             "agg": {"sinks": 10, "buffers": 1, "inverters": 0, "gates": 0,
                     "min": {"late_rise": 200.0}, "max": {"late_rise": 900.0}},
             "ticks": null}
        ]})).unwrap();
        let l = layout(&c, Edge::Rise);
        // The own sinks of the root: 300 to 400, not the 200 to 900 of everything below it.
        let own = l.slot(0).unwrap();
        assert_eq!(own.agg.sinks, 2);
        assert_eq!(own.agg.min.late_rise, Some(300.0));
        assert_eq!(own.agg.max.late_rise, Some(400.0));
        // The collapsed subtree keeps the range of its subtree, which holds the extremes.
        let sub = l.slot(1).unwrap();
        assert_eq!(sub.agg.min.late_rise, Some(200.0));
        assert_eq!(sub.agg.max.late_rise, Some(900.0));
    }
}
