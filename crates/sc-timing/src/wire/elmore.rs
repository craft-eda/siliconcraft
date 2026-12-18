//! The RC tree of a net and its Elmore delays.
//!
//! The wire model of the timing engine design (section 4): an edge of length `L` has
//! `R = r L` and `C = c L`, and the capacitance is split equally between its two nodes. The
//! Elmore delay of a node is the first moment of the impulse response of its voltage transfer,
//! the time constant of the one-pole approximation in eq. (2) and (3) of O'Brien and Savarino
//! (ICCAD 1989, reprinted in *The Best of ICCAD*, Kluwer 2003, p. 395). For an RC tree
//! it is `T_i = sum_k R_ki C_k`, the sum over all capacitors `k` of the capacitance times the
//! resistance shared by the paths from the root to `i` and to `k` (Rubinstein, Penfield,
//! Horowitz, IEEE TCAD 2(3), 1983). It is computed in two passes over the tree: the
//! downstream capacitance of every node in reverse preorder, then the delay in preorder
//! (`T_i = T_parent + R_i C_down(i)`).

use sc_core::geom::Point;
use sc_core::id::LibCellId;

use super::unit_rc::UnitRc;
use crate::delay::PackedLib;
use crate::types::Rf;
use sc_steiner::Tree;

/// An RC tree in preorder: the parent of node `i` has a lower index than `i`, and node 0 is the
/// root, the driver. All sums run in node order, so results are the same on every run.
#[derive(Clone, Debug, PartialEq)]
pub struct RcTree {
    /// The parent of each node. The root's is itself (0).
    pub parent: Vec<u32>,
    /// The resistance in kOhm of the edge from the parent to the node. 0 for the root.
    pub r: Vec<f64>,
    /// The capacitance in fF at the node: half of each incident edge, and the pin capacitance.
    /// The Elmore delay uses this lumped form; for the first moment it is exact.
    pub c: Vec<f64>,
    /// The total wire capacitance in fF of the edge from the parent. 0 for the root. The pi
    /// model uses it as a distributed segment.
    pub edge_c: Vec<f64>,
    /// The pin capacitance in fF at the node, without wire capacitance.
    pub pin_c: Vec<f64>,
    /// The node of this tree for each node of the [`Tree`] it was built from.
    pub node: Vec<u32>,
}

impl RcTree {
    /// Builds the RC tree of `tree`.
    ///
    /// `pin_caps_ff[i]` is the capacitance in fF of tree node `i`, for the pins (the nodes
    /// before the Steiner points); nodes past its end have none. The caller takes it from the
    /// library for the edge at the sinks, which is the output edge of the driver, and the
    /// driver pin has 0. Wire capacitance is added here and never counted as a pin
    /// capacitance. Coordinates are in DBU; `dbu_per_um` converts them to microns. The
    /// horizontal and the vertical part of an edge each use their own unit RC.
    ///
    /// With a sink stub in `unit` (`UnitRc::sink`, not `(0, 0)`), each sink (the tree nodes
    /// `1..pin_caps_ff.len()`) gets one more node after all others: a leaf below the place of
    /// the pin in the tree, joined by an edge of the stub resistance and capacitance, that
    /// carries the pin capacitance. `node` then names that leaf for the sink, and the place in
    /// the tree is a node with no entry in `node`. The driver has no stub.
    ///
    /// # Panics
    /// Panics when an edge of `tree` has a parent that no earlier edge reached, which a tree
    /// from [`steiner`](sc_steiner::steiner) never has.
    #[must_use]
    #[allow(clippy::many_single_char_names, reason = "the symbols of the paper")]
    pub fn build(tree: &Tree, unit: &UnitRc, dbu_per_um: f64, pin_caps_ff: &[f64]) -> RcTree {
        let n = tree.nodes.len();
        let mut node = vec![u32::MAX; n];
        let mut parent = Vec::with_capacity(n);
        let mut r = Vec::with_capacity(n);
        let mut c = Vec::with_capacity(n);
        let mut edge_c = Vec::with_capacity(n);
        let mut pin_c = Vec::with_capacity(n);
        if n == 0 {
            return RcTree {
                parent,
                r,
                c,
                edge_c,
                pin_c,
                node,
            };
        }
        node[0] = 0;
        parent.push(0);
        r.push(0.0);
        c.push(0.0);
        edge_c.push(0.0);
        pin_c.push(0.0);
        for &(p, ch) in &tree.edges {
            let pp = node[p as usize];
            assert!(pp != u32::MAX, "edge from a node that no edge reached");
            let (a, b) = (tree.nodes[p as usize], tree.nodes[ch as usize]);
            let (dx, dy) = lengths_um(a, b, dbu_per_um);
            let er = unit.h.0 * dx + unit.v.0 * dy;
            let ec = unit.h.1 * dx + unit.v.1 * dy;
            let id = u32::try_from(parent.len()).unwrap_or(u32::MAX);
            node[ch as usize] = id;
            parent.push(pp);
            r.push(er);
            c.push(0.5 * ec);
            edge_c.push(ec);
            pin_c.push(0.0);
            c[pp as usize] += 0.5 * ec;
        }
        // The stub of each sink pin: a leaf from the place of the pin in the tree, which takes
        // the pin. The place stays a node of the tree (a sink that is also a branch point keeps
        // its branches there), so the stub resistance is only on the path to its own pin.
        let (sr, sc) = unit.sink;
        if sr != 0.0 || sc != 0.0 {
            for slot in node.iter_mut().take(pin_caps_ff.len().min(n)).skip(1) {
                let at = *slot;
                if at == u32::MAX {
                    continue;
                }
                let id = u32::try_from(parent.len()).unwrap_or(u32::MAX);
                *slot = id;
                parent.push(at);
                r.push(sr);
                c.push(0.5 * sc);
                edge_c.push(sc);
                pin_c.push(0.0);
                c[at as usize] += 0.5 * sc;
            }
        }
        for (i, &cap) in pin_caps_ff.iter().enumerate().take(n) {
            let id = node[i];
            if id != u32::MAX {
                c[id as usize] += cap;
                pin_c[id as usize] += cap;
            }
        }
        RcTree {
            parent,
            r,
            c,
            edge_c,
            pin_c,
            node,
        }
    }

    /// The number of nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    /// Whether the tree has no node.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    /// The total capacitance in fF: wire and pins, summed in node order.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn total_c(&self) -> f64 {
        self.c.iter().sum()
    }
}

/// The pin capacitances in fF of the pins of a net, in pin order, for [`RcTree::build`].
///
/// Each `(cell, pin)` is a library pin; `None` is a pin without library capacitance (the
/// driver, or a port, whose load is added by the caller). The capacitance is taken for `rf`,
/// the edge at the sinks, which is the output edge of the driver: the rise capacitance for a
/// rising sink and the fall capacitance for a falling one (the plain capacitance when the
/// library gives no edge capacitance, applied when the library is packed).
#[must_use]
pub fn pin_caps_ff(
    lib: &PackedLib,
    pins: impl IntoIterator<Item = Option<(LibCellId, u16)>>,
    rf: Rf,
) -> Vec<f64> {
    pins.into_iter()
        .map(|p| p.map_or(0.0, |(cell, pin)| lib.pin_cap_ff(cell, pin, rf)))
        .collect()
}

/// The horizontal and vertical length in microns between two points.
fn lengths_um(a: Point, b: Point, dbu_per_um: f64) -> (f64, f64) {
    let dx = (i64::from(a.x) - i64::from(b.x)).abs();
    let dy = (i64::from(a.y) - i64::from(b.y)).abs();
    #[allow(clippy::cast_precision_loss, reason = "coordinates are far below 2^53")]
    (dx as f64 / dbu_per_um, dy as f64 / dbu_per_um)
}

/// The Elmore delay in ps of every node of `t` (kOhm times fF is ps).
#[must_use]
pub fn elmore(t: &RcTree) -> Vec<f64> {
    let n = t.len();
    // Downstream capacitance: children come after their parent, so a reverse sweep adds each
    // finished node into its parent.
    let mut down = t.c.clone();
    for i in (1..n).rev() {
        down[t.parent[i] as usize] += down[i];
    }
    let mut d = vec![0.0; n];
    for i in 1..n {
        d[i] = d[t.parent[i] as usize] + t.r[i] * down[i];
    }
    d
}

#[cfg(test)]
#[allow(
    clippy::manual_midpoint,
    clippy::many_single_char_names,
    clippy::float_cmp,
    reason = "hand values in numeric tests"
)]
mod tests {
    use super::*;

    fn p(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    /// `r` and `c` per micron in both directions unless given.
    fn unit() -> UnitRc {
        UnitRc {
            h: (0.002, 0.1),
            v: (0.004, 0.3),
            sink: crate::wire::unit_rc::NO_SINK,
        }
    }

    #[test]
    fn two_pin_net_hand_values() {
        // 100 um at 1000 DBU per um, horizontal. R = 0.2 kOhm, wire C = 10 fF.
        let tree = Tree {
            nodes: vec![p(0, 0), p(100_000, 0)],
            edges: vec![(0, 1)],
        };
        let rc = RcTree::build(&tree, &unit(), 1000.0, &[0.0, 3.0]);
        assert_eq!(rc.r, [0.0, 0.2]);
        assert_eq!(rc.c, [5.0, 5.0 + 3.0]);
        assert_eq!(rc.total_c(), 13.0);
        // Elmore = r L (c L / 2 + C_pin) = 0.2 * (5 + 3) = 1.6 ps.
        let d = elmore(&rc);
        assert_eq!(d, [0.0, 0.2 * 8.0]);
    }

    #[test]
    fn three_pin_net_one_steiner_point() {
        // Driver (0,0), Steiner point s (50,0), sinks a (50,20) and b (100,0), in microns.
        // Tree node order: pins 0, 1 (a), 2 (b), then the Steiner point 3.
        let tree = Tree {
            nodes: vec![p(0, 0), p(50_000, 20_000), p(100_000, 0), p(50_000, 0)],
            edges: vec![(0, 3), (3, 1), (3, 2)],
        };
        let rc = RcTree::build(&tree, &unit(), 1000.0, &[0.0, 2.0, 4.0]);
        // Edges: driver-s 50 um horizontal (R 0.1, C 5); s-a 20 um vertical (R 0.08, C 6);
        // s-b 50 um horizontal (R 0.1, C 5).
        let (ds, da, db) = (
            rc.node[3] as usize,
            rc.node[1] as usize,
            rc.node[2] as usize,
        );
        assert_eq!(rc.parent[ds], 0);
        assert_eq!((rc.parent[da], rc.parent[db]), (rc.node[3], rc.node[3]));
        assert_eq!((rc.r[ds], rc.r[da], rc.r[db]), (0.1, 0.08, 0.1));
        // Node caps: root 2.5; s 2.5 + 3 + 2.5; a 3 + 2; b 2.5 + 4.
        assert_eq!(rc.c[0], 2.5);
        assert_eq!(rc.c[ds], 8.0);
        assert_eq!((rc.c[da], rc.c[db]), (5.0, 6.5));
        let d = elmore(&rc);
        // Downstream of s: 8 + 5 + 6.5 = 19.5. T_s = 0.1 * 19.5 = 1.95.
        // T_a = T_s + 0.08 * 5 = 2.35; T_b = T_s + 0.1 * 6.5 = 2.6.
        assert!((d[ds] - 1.95).abs() < 1e-12, "{}", d[ds]);
        assert!((d[da] - 2.35).abs() < 1e-12, "{}", d[da]);
        assert!((d[db] - 2.6).abs() < 1e-12, "{}", d[db]);
    }

    #[test]
    fn vertical_only_net_uses_vertical_rc() {
        let tree = Tree {
            nodes: vec![p(7000, 0), p(7000, 50_000)],
            edges: vec![(0, 1)],
        };
        let rc = RcTree::build(&tree, &unit(), 1000.0, &[0.0, 0.0]);
        // 50 um at r 0.004 and c 0.3: R 0.2, C 15.
        assert_eq!(rc.r[1], 0.2);
        assert_eq!(rc.total_c(), 15.0);
        assert_eq!(elmore(&rc)[1], 0.2 * 7.5);
    }

    #[test]
    fn l_shaped_edge_uses_each_direction_for_its_part() {
        // 10 um across and 20 um up in one edge.
        let tree = Tree {
            nodes: vec![p(0, 0), p(10_000, 20_000)],
            edges: vec![(0, 1)],
        };
        let rc = RcTree::build(&tree, &unit(), 1000.0, &[]);
        assert!((rc.r[1] - (0.002 * 10.0 + 0.004 * 20.0)).abs() < 1e-15);
        assert!((rc.total_c() - (0.1 * 10.0 + 0.3 * 20.0)).abs() < 1e-12);
    }

    #[test]
    fn zero_length_net_has_zero_wire_delay() {
        // Two pins at the same place: no wire R or C, so the Elmore delay is 0 whatever the
        // pin cap.
        let tree = Tree {
            nodes: vec![p(5, 5), p(5, 5)],
            edges: vec![(0, 1)],
        };
        let rc = RcTree::build(&tree, &unit(), 1000.0, &[0.0, 9.0]);
        assert_eq!(rc.r[1], 0.0);
        assert_eq!(elmore(&rc), [0.0, 0.0]);
        assert_eq!(rc.total_c(), 9.0);
    }

    #[test]
    fn pin_cap_uses_driver_edge() {
        use crate::delay::testlib::{a_y, master, one, pin};
        use sc_db::library::PinDirection;
        let m = master(
            "INV",
            vec![
                pin("A", PinDirection::Input, 2.0, Some(2.5), Some(1.5)),
                pin("Y", PinDirection::Output, 0.0, None, None),
            ],
            vec![],
        );
        let plain = master("BUF", a_y(4.0), vec![]);
        let set = one(vec![plain, m]);
        let (lib, _) = PackedLib::build(&set).unwrap();
        let inv = set.cell("INV").unwrap();
        let buf = set.cell("BUF").unwrap();
        let pins = || [None, Some((inv, 0)), Some((buf, 0))];
        // A rising driver edge reads the rise cap of a sink, a falling edge the fall cap; a
        // pin without edge caps gives its plain cap for both.
        assert_eq!(pin_caps_ff(&lib, pins(), Rf::Rise), [0.0, 2.5, 4.0]);
        assert_eq!(pin_caps_ff(&lib, pins(), Rf::Fall), [0.0, 1.5, 4.0]);
    }

    #[test]
    fn wire_c_is_not_part_of_the_pin_cap() {
        // The pin caps given are used as they are; the wire adds its own on top, once.
        let tree = Tree {
            nodes: vec![p(0, 0), p(10_000, 0)],
            edges: vec![(0, 1)],
        };
        let with = RcTree::build(&tree, &unit(), 1000.0, &[0.0, 2.0]);
        let without = RcTree::build(&tree, &unit(), 1000.0, &[0.0, 0.0]);
        assert_eq!(with.total_c() - without.total_c(), 2.0);
        assert_eq!(without.total_c(), 0.1 * 10.0);
    }

    /// `unit()` with a stub of 0.05 kOhm and 0.4 fF at each sink.
    fn stub_unit() -> UnitRc {
        UnitRc {
            sink: (0.05, 0.4),
            ..unit()
        }
    }

    #[test]
    fn a_sink_stub_adds_its_rc_between_the_tree_and_the_pin() {
        // 100 um horizontal: R 0.2, wire C 10; the stub R 0.05, C 0.4; pin 3 fF.
        let tree = Tree {
            nodes: vec![p(0, 0), p(100_000, 0)],
            edges: vec![(0, 1)],
        };
        let rc = RcTree::build(&tree, &stub_unit(), 1000.0, &[0.0, 3.0]);
        assert_eq!(rc.len(), 3);
        // The sink is the leaf below the place of the pin.
        assert_eq!(rc.node, [0, 2]);
        assert_eq!(rc.parent, [0, 0, 1]);
        assert_eq!(rc.r, [0.0, 0.2, 0.05]);
        assert_eq!(rc.edge_c, [0.0, 10.0, 0.4]);
        assert_eq!(rc.pin_c, [0.0, 0.0, 3.0]);
        assert!((rc.total_c() - 13.4).abs() < 1e-12, "{}", rc.total_c());
        // Elmore: 0.2 * (5 + 0.2 + 0.2 + 3) + 0.05 * (0.2 + 3).
        let d = elmore(&rc);
        let want = 0.2 * 8.4 + 0.05 * 3.2;
        assert!((d[2] - want).abs() < 1e-12, "{} {want}", d[2]);
    }

    #[test]
    fn a_stub_is_only_on_the_path_to_its_own_pin() {
        // Driver (0,0), sink a at (50,0) on the way to sink b at (100,0): a is a branch point.
        let tree = Tree {
            nodes: vec![p(0, 0), p(50_000, 0), p(100_000, 0)],
            edges: vec![(0, 1), (1, 2)],
        };
        let plain = RcTree::build(&tree, &unit(), 1000.0, &[0.0, 1.0, 1.0]);
        let stub = RcTree::build(&tree, &stub_unit(), 1000.0, &[0.0, 1.0, 1.0]);
        // Two stubs: 2 x 0.4 fF more, one node more per sink.
        assert_eq!(stub.len(), plain.len() + 2);
        assert!((stub.total_c() - plain.total_c() - 0.8).abs() < 1e-12);
        // The path to b runs through the place of a, not through the stub of a.
        let (a, b) = (stub.node[1] as usize, stub.node[2] as usize);
        let mut up = vec![b];
        while *up.last().unwrap() != 0 {
            up.push(stub.parent[*up.last().unwrap()] as usize);
        }
        assert!(!up.contains(&a), "{up:?}");
        let rs: f64 = up.iter().map(|&k| stub.r[k]).sum();
        assert!((rs - (0.1 + 0.1 + 0.05)).abs() < 1e-12, "{rs}");
        // The driver has no stub, and no Steiner point gets one.
        assert_eq!(stub.node[0], 0);
    }

    #[test]
    fn a_zero_stub_builds_the_same_tree() {
        let tree = Tree {
            nodes: vec![p(0, 0), p(50_000, 20_000), p(100_000, 0), p(50_000, 0)],
            edges: vec![(0, 3), (3, 1), (3, 2)],
        };
        let caps = [0.0, 2.0, 4.0];
        let zero = UnitRc {
            sink: (0.0, 0.0),
            ..unit()
        };
        assert_eq!(
            RcTree::build(&tree, &zero, 1000.0, &caps),
            RcTree::build(&tree, &unit(), 1000.0, &caps)
        );
    }
}
