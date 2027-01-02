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

use craft_core::geom::Point;
use craft_core::id::LibCellId;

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
    /// With via stacks in `unit` (`UnitRc::via`, not [`NO_VIA`](super::unit_rc::NO_VIA)) the
    /// resistance is that of the segments of the tree, the straight runs between bends and
    /// branch points, on one layer per direction:
    ///
    /// - A tree edge with a horizontal and a vertical part is two segments with a bend, which
    ///   pays the stack between the two layers (`Vias::bend`). Its first segment continues the
    ///   direction the wire arrives in at its parent node, so only the bend changes layer; an
    ///   edge that leaves the driver runs its horizontal part first.
    /// - An edge that leaves a node in the other direction than the wire arrives in (a branch
    ///   off a trunk, or a turn at a node) pays the same stack at its start. A node on a
    ///   straight run, pin or not, cuts no segment and costs nothing.
    /// - The driver pin is joined to its wires by the stack from the pin layer to the layer of
    ///   the first segment that leaves it (`Vias::pin`), one node below the driver that every
    ///   edge with a length out of the driver (or out of a node at its place, which an edge
    ///   with no length reaches) starts from, so the stack lies on the path of every sink.
    /// - Two branches that leave one node in the other direction each pay their own stack.
    /// - Each sink pin is joined to the wire that reaches its place by the stack from the layer
    ///   of that wire down to the pin layer, on its own path only (the leaf below).
    ///
    /// An edge with no length has no resistance and no via, and a pin that no wire reaches (it
    /// lies on the driver) has no stack. The resistance of an edge is the sum of its segments
    /// and vias; its capacitance is split between its two nodes.
    ///
    /// With via stacks or a stub capacitance (`UnitRc::sink_c`, not 0), each sink (the tree
    /// nodes `1..pin_caps_ff.len()`) gets one more node after all others: a leaf below the
    /// place of the pin in the tree, joined by an edge of the stack resistance and the stub
    /// capacitance, that carries the pin capacitance. `node` then names that leaf for the
    /// sink, and the place in the tree is a node with no entry in `node`. The driver has no
    /// leaf.
    ///
    /// # Panics
    /// Panics when an edge of `tree` has a parent that no earlier edge reached, which a tree
    /// from [`steiner`](sc_steiner::steiner) never has.
    #[must_use]
    #[allow(clippy::many_single_char_names, reason = "the symbols of the paper")]
    pub fn build(tree: &Tree, unit: &UnitRc, dbu_per_um: f64, pin_caps_ff: &[f64]) -> RcTree {
        RcTree::build_with(tree, unit, dbu_per_um, pin_caps_ff, None)
    }

    /// As [`RcTree::build`], with the resistance and the capacitance of each edge (kOhm and fF)
    /// from `rate(a, b)` of its two end points when it is given, instead of the rates of
    /// `unit` times the lengths of its parts. The via stacks and the stub of `unit` are
    /// unchanged. With `None` the tree is that of [`RcTree::build`] bit for bit.
    ///
    /// # Panics
    /// As [`RcTree::build`].
    #[must_use]
    #[allow(clippy::many_single_char_names, reason = "the symbols of the paper")]
    pub fn build_with(
        tree: &Tree,
        unit: &UnitRc,
        dbu_per_um: f64,
        pin_caps_ff: &[f64],
        rate: Option<&dyn Fn(craft_core::geom::Point, craft_core::geom::Point) -> (f64, f64)>,
    ) -> RcTree {
        let n = tree.nodes.len();
        let mut t = RcTree {
            parent: Vec::with_capacity(n),
            r: Vec::with_capacity(n),
            c: Vec::with_capacity(n),
            edge_c: Vec::with_capacity(n),
            pin_c: Vec::with_capacity(n),
            node: vec![u32::MAX; n],
        };
        if n == 0 {
            return t;
        }
        t.node[0] = 0;
        t.parent.push(0);
        t.r.push(0.0);
        t.c.push(0.0);
        t.edge_c.push(0.0);
        t.pin_c.push(0.0);
        let vias = !unit.via.is_none();
        // The direction (0 horizontal, 1 vertical) of the wire that arrives at each tree node;
        // `NO_DIR` for the driver and for a node that no wire with a length reaches.
        let mut arrives = vec![NO_DIR; if vias { n } else { 0 }];
        // The node below the driver that its wires start from, once an edge with a length
        // leaves the driver, and the direction of the first segment there.
        let mut top: Option<(u32, u8)> = None;
        for &(p, ch) in &tree.edges {
            let mut pp = t.node[p as usize];
            assert!(pp != u32::MAX, "edge from a node that no edge reached");
            let (a, b) = (tree.nodes[p as usize], tree.nodes[ch as usize]);
            let (dx, dy) = lengths_um(a, b, dbu_per_um);
            let (mut er, mut ec) = match rate {
                Some(f) => f(a, b),
                None => (unit.h.0 * dx + unit.v.0 * dy, unit.h.1 * dx + unit.v.1 * dy),
            };
            if vias {
                let mut from = arrives[p as usize];
                if from == NO_DIR && (dx > 0.0 || dy > 0.0) {
                    // A wire out of the driver, or out of a node at the place of the driver
                    // (no wire reaches it): the stack up from the pin layer, as one node that
                    // every such wire starts from.
                    let (at, dir) = *top.get_or_insert_with(|| {
                        let first = u8::from(dx <= 0.0);
                        {
                            let k = usize::from(first);
                            (t.add(0, unit.via.pin[k], unit.via.pin_c[k]), first)
                        }
                    });
                    pp = at;
                    from = dir;
                }
                let (branch, bend, to) = bends(from, dx, dy);
                if branch {
                    // The wire that arrives goes on past the branch.
                    er += unit.via.bend;
                    ec += unit.via.bend_c - unit.via.end_c[usize::from(from)];
                }
                if bend {
                    er += unit.via.bend;
                    ec += unit.via.bend_c;
                }
                arrives[ch as usize] = to;
            }
            let id = t.add(pp, er, ec);
            t.node[ch as usize] = id;
        }
        // The leaf of each sink pin, from the place of the pin in the tree, which takes the pin.
        // The place stays a node of the tree (a sink that is also a branch point keeps its
        // branches there), so the stack down to a pin is only on the path to that pin.
        if vias || unit.sink_c != 0.0 {
            // The wire of a pin with a wire out of its place goes on there.
            let mut on = vec![false; if vias { n } else { 0 }];
            for &(from, _) in tree.edges.iter().filter(|_| vias) {
                on[from as usize] = true;
            }
            for i in 1..pin_caps_ff.len().min(n) {
                let at = t.node[i];
                if at == u32::MAX {
                    continue;
                }
                let (sr, sc) = match arrives.get(i) {
                    Some(&d) if d != NO_DIR => {
                        let k = usize::from(d);
                        let goes_on = on.get(i).is_some_and(|on| *on);
                        let end = if goes_on { unit.via.end_c[k] } else { 0.0 };
                        (unit.via.pin[k], unit.via.pin_c[k] - end)
                    }
                    _ => (0.0, 0.0),
                };
                let id = t.add(at, sr, unit.sink_c + sc);
                t.node[i] = id;
            }
        }
        for (i, &cap) in pin_caps_ff.iter().enumerate().take(n) {
            let id = t.node[i];
            if id != u32::MAX {
                t.c[id as usize] += cap;
                t.pin_c[id as usize] += cap;
            }
        }
        t
    }

    /// Adds a node below `parent`, joined by an edge of the resistance `r` (kOhm) and the wire
    /// capacitance `ec` (fF), which is split between the two nodes; returns the node.
    fn add(&mut self, parent: u32, r: f64, ec: f64) -> u32 {
        let id = u32::try_from(self.parent.len()).unwrap_or(u32::MAX);
        self.parent.push(parent);
        self.r.push(r);
        self.c.push(0.5 * ec);
        self.edge_c.push(ec);
        self.pin_c.push(0.0);
        self.c[parent as usize] += 0.5 * ec;
        id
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

/// No direction of arrival: the driver, or a node that no wire with a length reaches.
const NO_DIR: u8 = u8::MAX;

/// Whether there is a stack between the two layers at the start of a tree edge (a branch) and within
/// it (a bend), for an edge with a horizontal part `dx` and a vertical part
/// `dy` (um), which leaves a node where the wire arrives in the direction `from` (0 horizontal, 1
/// vertical, [`NO_DIR`] for none), and the direction the edge arrives in at its end.
///
/// The edge runs the part in the direction of arrival first. An edge with no length has no via and keeps
/// `from`; an edge with a length has a direction of arrival (the caller gives a wire out of the
/// driver the direction of the driver stack).
fn bends(from: u8, dx: f64, dy: f64) -> (bool, bool, u8) {
    let (across, up) = (dx > 0.0, dy > 0.0);
    if !across && !up {
        return (false, false, from);
    }
    debug_assert!(
        from != NO_DIR,
        "a wire with a length and no direction of arrival"
    );
    let (first, bend) = match (across, up) {
        (true, true) => (from, true),
        (true, false) => (0, false),
        _ => (1, false),
    };
    (first != from, bend, if bend { 1 - first } else { first })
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
    craft_core::rc::elmore(&t.parent, &t.r, &t.c).1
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
            via: crate::wire::unit_rc::NO_VIA,
            sink_c: 0.0,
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
        use craft_db::library::PinDirection;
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

    /// `unit()` with a stub of 0.4 fF at each sink.
    fn stub_unit() -> UnitRc {
        UnitRc {
            sink_c: 0.4,
            ..unit()
        }
    }

    /// `unit()` with via stacks: 0.03 kOhm from the pin layer to the horizontal layer, 0.01 to
    /// the vertical one and 0.02 between the two.
    fn via_unit() -> UnitRc {
        UnitRc {
            via: crate::wire::unit_rc::Vias {
                pin: [0.03, 0.01],
                bend: 0.02,
                ..crate::wire::unit_rc::NO_VIA
            },
            ..unit()
        }
    }

    /// The resistance of the path from the driver to rc node `k`.
    fn path_r(rc: &RcTree, mut k: usize) -> f64 {
        let mut sum = 0.0;
        while k != 0 {
            sum += rc.r[k];
            k = rc.parent[k] as usize;
        }
        sum
    }

    fn close(got: f64, want: f64) {
        assert!((got - want).abs() < 1e-12, "{got} {want}");
    }

    #[test]
    fn a_sink_stub_adds_its_capacitance_between_the_tree_and_the_pin() {
        // 100 um horizontal: R 0.2, wire C 10; the stub C 0.4; pin 3 fF.
        let tree = Tree {
            nodes: vec![p(0, 0), p(100_000, 0)],
            edges: vec![(0, 1)],
        };
        let rc = RcTree::build(&tree, &stub_unit(), 1000.0, &[0.0, 3.0]);
        assert_eq!(rc.len(), 3);
        // The sink is the leaf below the place of the pin.
        assert_eq!(rc.node, [0, 2]);
        assert_eq!(rc.parent, [0, 0, 1]);
        assert_eq!(rc.r, [0.0, 0.2, 0.0]);
        assert_eq!(rc.edge_c, [0.0, 10.0, 0.4]);
        assert_eq!(rc.pin_c, [0.0, 0.0, 3.0]);
        close(rc.total_c(), 13.4);
        // Elmore: 0.2 * (5 + 0.2 + 0.2 + 3).
        close(elmore(&rc)[2], 0.2 * 8.4);
    }

    #[test]
    fn a_two_pin_net_pays_the_stack_at_the_driver_and_at_the_sink() {
        // 100 um horizontal: the stack up 0.03, the wire 0.2, the stack down 0.03.
        let tree = Tree {
            nodes: vec![p(0, 0), p(100_000, 0)],
            edges: vec![(0, 1)],
        };
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &[0.0, 3.0]);
        // The driver, the top of its stack, the place of the sink, the sink.
        assert_eq!(rc.node, [0, 3]);
        assert_eq!(rc.parent, [0, 0, 1, 2]);
        assert_eq!(rc.r, [0.0, 0.03, 0.2, 0.03]);
        assert_eq!(rc.c, [0.0, 5.0, 5.0, 3.0]);
        close(path_r(&rc, 3), 0.26);
        // Elmore: 0.03 * 13 + 0.2 * 8 + 0.03 * 3.
        close(elmore(&rc)[3], 0.39 + 1.6 + 0.09);
        // A vertical net takes the stacks and the rate of the vertical layer.
        let tree = Tree {
            nodes: vec![p(0, 0), p(0, 50_000)],
            edges: vec![(0, 1)],
        };
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &[0.0, 3.0]);
        assert_eq!(rc.r, [0.0, 0.01, 0.2, 0.01]);
    }

    #[test]
    fn an_edge_with_a_bend_is_two_segments_and_the_stack_between_their_layers() {
        // 10 um across, then 20 um up: 0.03 up to the horizontal layer, 0.02 of wire, the bend
        // 0.02, 0.08 of wire, and 0.01 down from the vertical layer.
        let tree = Tree {
            nodes: vec![p(0, 0), p(10_000, 20_000)],
            edges: vec![(0, 1)],
        };
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &[0.0, 1.0]);
        assert_eq!(rc.r[1], 0.03);
        close(rc.r[2], 0.02 + 0.02 + 0.08);
        assert_eq!(rc.r[3], 0.01);
        close(path_r(&rc, 3), 0.16);
        // The capacitance is that of the two parts, as without vias.
        close(rc.total_c(), 0.1 * 10.0 + 0.3 * 20.0 + 1.0);
    }

    /// Breaks when the capacitance of a stack is at the wrong place, or when a wire that goes on past a
    /// pin or a branch has an end there.
    #[test]
    fn stacks_have_capacitance_at_pins_bends_and_branches() {
        let unit = UnitRc {
            via: crate::wire::unit_rc::Vias {
                pin_c: [0.5, 0.7],
                bend_c: 0.4,
                end_c: [0.1, 0.2],
                ..via_unit().via
            },
            ..via_unit()
        };
        let extra = |tree: &Tree, pins: &[f64]| {
            let with = RcTree::build(tree, &unit, 1000.0, pins);
            let without = RcTree::build(tree, &via_unit(), 1000.0, pins);
            assert_eq!(with.r, without.r);
            with.total_c() - without.total_c()
        };
        let bend = Tree {
            nodes: vec![p(0, 0), p(10_000, 20_000)],
            edges: vec![(0, 1)],
        };
        // Up to the horizontal wire, the bend, and down from the vertical one.
        close(extra(&bend, &[0.0, 1.0]), 0.5 + 0.4 + 0.7);
        // A trunk past the pin in the middle, with a branch up from there.
        let trunk = Tree {
            nodes: vec![p(0, 0), p(50_000, 0), p(100_000, 0), p(50_000, 20_000)],
            edges: vec![(0, 1), (1, 2), (1, 3)],
        };
        let branch = 0.4 - 0.1;
        let pins = (0.5 - 0.1) + 0.5 + 0.7;
        close(extra(&trunk, &[0.0, 1.0, 1.0, 1.0]), 0.5 + branch + pins);
    }

    #[test]
    fn a_branch_off_a_trunk_pays_the_stack_and_the_trunk_does_not() {
        // Driver (0,0), Steiner point s (50,0), sinks a (50,20) and b (100,0), in microns.
        let tree = Tree {
            nodes: vec![p(0, 0), p(50_000, 20_000), p(100_000, 0), p(50_000, 0)],
            edges: vec![(0, 3), (3, 1), (3, 2)],
        };
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &[0.0, 2.0, 4.0]);
        let (a, b) = (rc.node[1] as usize, rc.node[2] as usize);
        // a: stack 0.03, trunk 0.1, the branch 0.02 + 0.08, down 0.01.
        close(path_r(&rc, a), 0.24);
        // b: stack 0.03, trunk 0.1 + 0.1 with no via at s, down 0.03.
        close(path_r(&rc, b), 0.26);
        // The stack at the driver is on both paths: one node below the driver.
        assert_eq!(rc.r[1], 0.03);
        assert_eq!(rc.parent.iter().filter(|&&q| q == 0).count(), 2);
        // Node capacitances: top 2.5, s 8, the place of a 3, of b 2.5, the pins 2 and 4.
        // T(top) = 0.03 * 22; T(s) = T(top) + 0.1 * 19.5; T(a) = T(s) + 0.1 * 5 + 0.01 * 2;
        // T(b) = T(s) + 0.1 * 6.5 + 0.03 * 4.
        let d = elmore(&rc);
        close(d[a], 0.66 + 1.95 + 0.5 + 0.02);
        close(d[b], 0.66 + 1.95 + 0.65 + 0.12);
    }

    #[test]
    fn a_pin_on_a_straight_run_cuts_no_segment() {
        // Eight sinks every 10 um on one horizontal line: the tree has an edge per pin, the
        // wire is one segment. The path to the last sink has the stack at the driver, 80 um of
        // wire and its own stack, whatever the number of pins it passes.
        let nodes: Vec<Point> = (0..=8).map(|k| p(10_000 * k, 0)).collect();
        let edges: Vec<(u32, u32)> = (0..8).map(|k| (k, k + 1)).collect();
        let tree = Tree { nodes, edges };
        let caps = vec![1.0; 9];
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &caps);
        let last = rc.node[8] as usize;
        close(path_r(&rc, last), 0.03 + 0.002 * 80.0 + 0.03);
        close(path_r(&rc, rc.node[1] as usize), 0.03 + 0.002 * 10.0 + 0.03);
        // The net holds one stack per pin: the driver's and eight sinks'.
        close(rc.r.iter().sum::<f64>(), 0.002 * 80.0 + 9.0 * 0.03);
        // The same resistance as stubs alone (no stack at the driver, 0.03 at each sink) has
        // the same total less one stack and a shorter path to every sink.
        let stubs_only = 0.002 * 80.0 + 0.03;
        assert!(path_r(&rc, last) > stubs_only);
    }

    #[test]
    fn a_turn_at_a_pin_pays_the_stack_between_the_layers() {
        // Driver (0,0), sink a (10,0), sink b (10,20): the wire to b turns at the place of a.
        let tree = Tree {
            nodes: vec![p(0, 0), p(10_000, 0), p(10_000, 20_000)],
            edges: vec![(0, 1), (1, 2)],
        };
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &[0.0, 1.0, 1.0]);
        close(path_r(&rc, rc.node[1] as usize), 0.03 + 0.02 + 0.03);
        close(
            path_r(&rc, rc.node[2] as usize),
            0.03 + 0.02 + 0.02 + 0.08 + 0.01,
        );
    }

    #[test]
    fn a_second_wire_out_of_the_driver_shares_its_stack() {
        // Sinks to the right and above the driver: the first edge is horizontal, so the stack
        // goes to the horizontal layer and the vertical wire pays the stack between the layers.
        let tree = Tree {
            nodes: vec![p(0, 0), p(10_000, 0), p(0, 20_000)],
            edges: vec![(0, 1), (0, 2)],
        };
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &[0.0, 1.0, 1.0]);
        assert_eq!(rc.parent.iter().filter(|&&q| q == 0).count(), 2);
        close(path_r(&rc, rc.node[1] as usize), 0.03 + 0.02 + 0.03);
        close(path_r(&rc, rc.node[2] as usize), 0.03 + 0.02 + 0.08 + 0.01);
    }

    #[test]
    fn wires_out_of_a_node_at_the_driver_share_the_stack_of_the_driver() {
        // Sink a lies on the driver; b is 10 um to the right of a, c 20 um above the driver.
        let tree = Tree {
            nodes: vec![p(0, 0), p(0, 0), p(10_000, 0), p(0, 20_000)],
            edges: vec![(0, 1), (1, 2), (0, 3)],
        };
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &[0.0, 1.0, 1.0, 1.0]);
        // One stack below the driver, to the horizontal layer of the first wire.
        assert_eq!(rc.r.iter().filter(|&&r| r == 0.03).count(), 2, "{:?}", rc.r);
        let top = rc.parent[rc.parent[rc.node[2] as usize] as usize];
        assert_eq!((rc.parent[top as usize], rc.r[top as usize]), (0, 0.03));
        close(path_r(&rc, rc.node[2] as usize), 0.03 + 0.02 + 0.03);
        // The vertical wire starts at the same node and pays the stack between the layers.
        close(path_r(&rc, rc.node[3] as usize), 0.03 + 0.02 + 0.08 + 0.01);
        assert_eq!(rc.parent[rc.parent[rc.node[3] as usize] as usize], top);
        // The sink on the driver has no wire and no stack.
        close(path_r(&rc, rc.node[1] as usize), 0.0);
    }

    #[test]
    fn an_edge_with_no_length_keeps_the_direction_of_arrival() {
        // Sink b lies on sink a, 10 um to the right of the driver: both land from the
        // horizontal layer, and the wire on to c (20 um up) pays the stack between the layers.
        let tree = Tree {
            nodes: vec![p(0, 0), p(10_000, 0), p(10_000, 0), p(10_000, 20_000)],
            edges: vec![(0, 1), (1, 2), (2, 3)],
        };
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &[0.0, 1.0, 1.0, 1.0]);
        close(path_r(&rc, rc.node[1] as usize), 0.03 + 0.02 + 0.03);
        close(path_r(&rc, rc.node[2] as usize), 0.03 + 0.02 + 0.03);
        close(
            path_r(&rc, rc.node[3] as usize),
            0.03 + 0.02 + 0.02 + 0.08 + 0.01,
        );
    }

    #[test]
    fn a_cross_pays_one_stack_for_each_branch() {
        // A horizontal trunk through s (10,0) to b (20,0), with a up and c down from s.
        let tree = Tree {
            nodes: vec![
                p(0, 0),
                p(10_000, 10_000),
                p(20_000, 0),
                p(10_000, -10_000),
                p(10_000, 0),
            ],
            edges: vec![(0, 4), (4, 1), (4, 2), (4, 3)],
        };
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &[0.0, 1.0, 1.0, 1.0]);
        for k in [1, 3] {
            close(
                path_r(&rc, rc.node[k] as usize),
                0.03 + 0.02 + 0.02 + 0.04 + 0.01,
            );
        }
        close(path_r(&rc, rc.node[2] as usize), 0.03 + 0.04 + 0.03);
    }

    #[test]
    fn a_net_with_no_length_has_no_stack() {
        // Two pins at one place: no wire, so no via and no delay.
        let tree = Tree {
            nodes: vec![p(5, 5), p(5, 5)],
            edges: vec![(0, 1)],
        };
        let rc = RcTree::build(&tree, &via_unit(), 1000.0, &[0.0, 9.0]);
        assert!(rc.r.iter().all(|&r| r == 0.0), "{:?}", rc.r);
        assert!(elmore(&rc).iter().all(|&d| d == 0.0));
        assert_eq!(rc.total_c(), 9.0);
    }

    #[test]
    fn a_stub_is_only_on_the_path_to_its_own_pin() {
        // Driver (0,0), sink a at (50,0) on the way to sink b at (100,0): a is a branch point.
        let tree = Tree {
            nodes: vec![p(0, 0), p(50_000, 0), p(100_000, 0)],
            edges: vec![(0, 1), (1, 2)],
        };
        let plain = RcTree::build(&tree, &unit(), 1000.0, &[0.0, 1.0, 1.0]);
        let stub = RcTree::build(
            &tree,
            &UnitRc {
                sink_c: 0.4,
                ..via_unit()
            },
            1000.0,
            &[0.0, 1.0, 1.0],
        );
        // Two stubs: 2 x 0.4 fF more; one node more per sink and one below the driver.
        assert_eq!(stub.len(), plain.len() + 3);
        assert!((stub.total_c() - plain.total_c() - 0.8).abs() < 1e-12);
        // The path to b runs through the place of a, not through the stub of a.
        let (a, b) = (stub.node[1] as usize, stub.node[2] as usize);
        let mut up = vec![b];
        while *up.last().unwrap() != 0 {
            up.push(stub.parent[*up.last().unwrap()] as usize);
        }
        assert!(!up.contains(&a), "{up:?}");
        close(path_r(&stub, b), 0.03 + 0.1 + 0.1 + 0.03);
        // The driver has no leaf, and no Steiner point gets one.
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
            via: crate::wire::unit_rc::NO_VIA,
            sink_c: 0.0,
            ..unit()
        };
        assert_eq!(
            RcTree::build(&tree, &zero, 1000.0, &caps),
            RcTree::build(&tree, &unit(), 1000.0, &caps)
        );
    }
}
