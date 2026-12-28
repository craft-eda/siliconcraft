//! Held metal: wires and vias of a net that the repair keeps while it routes the rest of the net
//! and the neighbours again. The antenna repair makes them (a hop to the layer above, which may
//! sit against the wiring of other nets) and hands them to the ECO route.
//!
//! The rules of a held piece:
//!
//! - Every plan that removes metal of its net leaves the piece (`plan_of_with`, the reset of the
//!   changed nets), and the loop removal never takes it ([`loops`](super::loops)).
//! - Other nets see it as a fixed shape of its net (`mark_engine`): they route around it and the
//!   repair never rips it for their sake.
//! - A changed net that starts again from nothing starts with its held pieces
//!   (`eco::start_routes`).
//! - At the end the pieces are checked ([`HeldNet::anchored`]): a hop end whose lower layer has
//!   no metal of the net is a stub, and the net is reported (`EcoReport::held_open`) so the
//!   caller can release the hold.
//!
//! Cost: a net with no held metal costs one binary search over the held nets; nothing else
//! reads the set.

use sc_core::geom::{Point, Rect};

use super::{DetailedInput, RoutedNet, RoutedVia, RoutedWire, Terminal};

/// The held metal of one net.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeldNet {
    /// The net, as `DetailedNet::id`.
    pub net: u32,
    /// The wires and vias.
    pub route: RoutedNet,
    /// The shapes of the held metal by library layer: the wire rectangles and every shape of
    /// the vias, as the store holds them.
    pub shapes: Vec<(u16, Rect)>,
}

/// The held metal of the nets, sorted by net.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    nets: Vec<HeldNet>,
}

impl Held {
    /// The set of `nets` (one entry per net after the call: the metal of equal nets is joined).
    #[must_use]
    pub fn new(mut nets: Vec<HeldNet>) -> Held {
        nets.sort_by_key(|n| n.net);
        let mut out: Vec<HeldNet> = Vec::with_capacity(nets.len());
        for n in nets {
            match out.last_mut() {
                Some(l) if l.net == n.net => {
                    l.route.wires.extend(n.route.wires);
                    l.route.vias.extend(n.route.vias);
                    l.shapes.extend(n.shapes);
                }
                _ => out.push(n),
            }
        }
        for n in &mut out {
            n.route.wires.sort_unstable();
            n.route.wires.dedup();
            n.route.vias.sort_unstable();
            n.route.vias.dedup();
        }
        Held { nets: out }
    }

    /// True when nothing is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nets.is_empty()
    }

    /// The held nets, by net.
    #[must_use]
    pub fn nets(&self) -> &[HeldNet] {
        &self.nets
    }

    /// The metal held for net `net` (as `DetailedNet::id`).
    #[must_use]
    pub fn of(&self, net: u32) -> Option<&HeldNet> {
        self.nets
            .binary_search_by_key(&net, |n| n.net)
            .ok()
            .map(|i| &self.nets[i])
    }

    /// The set without the nets `nets` (ascending).
    #[must_use]
    pub fn without(&self, nets: &[u32]) -> Held {
        Held {
            nets: self
                .nets
                .iter()
                .filter(|n| nets.binary_search(&n.net).is_err())
                .cloned()
                .collect(),
        }
    }
}

/// True when `w` lies on a wire of `h` (same layer and line, inside its span).
fn on_wire(h: &RoutedWire, w: &RoutedWire) -> bool {
    h.layer == w.layer
        && w.a.x.min(w.b.x) >= h.a.x.min(h.b.x)
        && w.a.x.max(w.b.x) <= h.a.x.max(h.b.x)
        && w.a.y.min(w.b.y) >= h.a.y.min(h.b.y)
        && w.a.y.max(w.b.y) <= h.a.y.max(h.b.y)
}

/// True when the wires of `route` on the layer and line of `h` cover `h` end to end.
fn covered(route: &RoutedNet, h: &RoutedWire) -> bool {
    let along_x = h.a.y == h.b.y;
    let key = |w: &RoutedWire| {
        if along_x {
            (w.a.y == w.b.y && w.a.y == h.a.y).then(|| (w.a.x.min(w.b.x), w.a.x.max(w.b.x)))
        } else {
            (w.a.x == w.b.x && w.a.x == h.a.x).then(|| (w.a.y.min(w.b.y), w.a.y.max(w.b.y)))
        }
    };
    let (lo, hi) = if along_x {
        (h.a.x.min(h.b.x), h.a.x.max(h.b.x))
    } else {
        (h.a.y.min(h.b.y), h.a.y.max(h.b.y))
    };
    let mut spans: Vec<(i32, i32)> = route
        .wires
        .iter()
        .filter(|w| w.layer == h.layer)
        .filter_map(key)
        .collect();
    spans.sort_unstable();
    let mut at = lo;
    for (a, b) in spans {
        if a <= at {
            at = at.max(b);
        }
    }
    at >= hi
}

/// True when the closed rectangle `outer` holds `inner`.
fn holds(outer: Rect, inner: Rect) -> bool {
    outer.lo.x <= inner.lo.x
        && outer.lo.y <= inner.lo.y
        && outer.hi.x >= inner.hi.x
        && outer.hi.y >= inner.hi.y
}

impl HeldNet {
    /// True when `w` is held metal or a piece of it.
    #[must_use]
    pub fn wire(&self, w: &RoutedWire) -> bool {
        self.route.wires.iter().any(|h| on_wire(h, w))
    }

    /// True when `v` is a held via.
    #[must_use]
    pub fn via(&self, v: &RoutedVia) -> bool {
        self.route.vias.binary_search(v).is_ok()
    }

    /// True when the shape `r` on library layer `l` lies inside a held shape.
    #[must_use]
    pub fn shape(&self, l: u16, r: Rect) -> bool {
        self.shapes.iter().any(|&(hl, h)| hl == l && holds(h, r))
    }

    /// True when every held wire and via is in `route` (a wire as a piece of one of its wires)
    /// and the lower end of every held via is joined to metal of the net that is not the held
    /// via itself: a wire on its lower layer that contains the point, another via at the point
    /// that has the layer, or a terminal of the net there. A via with no such metal is a stub:
    /// the lower layer holds its pad alone.
    #[must_use]
    pub(crate) fn anchored(
        &self,
        input: &DetailedInput,
        kit: &super::graph::Kit<'_>,
        terminals: &[Terminal],
        route: &RoutedNet,
    ) -> bool {
        let whole = self.route.wires.iter().all(|h| covered(route, h))
            && self.route.vias.iter().all(|v| route.vias.contains(v));
        if !whole {
            return false;
        }
        self.route.vias.iter().all(|v| {
            let via = &input.vias[v.via as usize];
            let Some(low) = kit.layers.iter().position(|l| l.lib == via.bottom) else {
                return true;
            };
            let low = low as u8;
            let at = |p: Point| p == v.at;
            let on = |w: &RoutedWire| {
                w.layer == low
                    && w.a.x.min(w.b.x) <= v.at.x
                    && v.at.x <= w.a.x.max(w.b.x)
                    && w.a.y.min(w.b.y) <= v.at.y
                    && v.at.y <= w.a.y.max(w.b.y)
            };
            let low_lib = via.bottom;
            route.wires.iter().any(on)
                || route.vias.iter().any(|o| {
                    let ov = &input.vias[o.via as usize];
                    o != v && at(o.at) && (ov.bottom == low_lib || ov.top == low_lib)
                })
                || terminals.iter().any(|t| t.layer == low && at(t.at))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::pins::tests::{input, kit, tech};
    use super::{Held, HeldNet};
    use crate::detailed::{RoutedNet, RoutedVia, RoutedWire, Terminal};
    use sc_core::geom::Point;

    fn pt(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    /// The hop of a net: a wire on layer 1 from (500, 500) to (900, 500) and `v1` vias at both
    /// ends (bottom layer 0).
    fn hop() -> RoutedNet {
        RoutedNet {
            wires: vec![RoutedWire {
                layer: 1,
                a: pt(500, 500),
                b: pt(900, 500),
            }],
            vias: vec![
                RoutedVia {
                    via: 1,
                    at: pt(500, 500),
                },
                RoutedVia {
                    via: 1,
                    at: pt(900, 500),
                },
            ],
        }
    }

    fn held() -> HeldNet {
        HeldNet {
            net: 3,
            route: hop(),
            shapes: Vec::new(),
        }
    }

    fn low(a: Point, b: Point) -> RoutedWire {
        RoutedWire { layer: 0, a, b }
    }

    fn anchored(route: &RoutedNet, terminals: &[Terminal]) -> bool {
        let t = tech();
        let i = input();
        let k = kit(&t, &i);
        held().anchored(&i, &k, terminals, route)
    }

    #[test]
    fn a_hop_with_metal_of_the_net_below_both_ends_is_anchored() {
        let mut r = hop();
        r.wires.push(low(pt(100, 500), pt(500, 500)));
        r.wires.push(low(pt(900, 500), pt(1500, 500)));
        assert!(anchored(&r, &[]));
    }

    #[test]
    fn a_hop_end_with_no_metal_below_is_a_stub() {
        // The lower wire of the far end is gone: the via pad alone is left on layer 0, which
        // the minimum area rule rejects and nothing can enlarge.
        let mut r = hop();
        r.wires.push(low(pt(100, 500), pt(500, 500)));
        assert!(!anchored(&r, &[]));
    }

    #[test]
    fn a_via_stack_or_a_pin_at_the_end_anchors_it() {
        let mut r = hop();
        r.wires.push(low(pt(100, 500), pt(500, 500)));
        // A via of the net at the far end whose top is the layer below the hop via.
        r.vias.push(RoutedVia {
            via: 0,
            at: pt(900, 500),
        });
        r.vias.sort_unstable();
        assert!(anchored(&r, &[]));
        let mut r = hop();
        r.wires.push(low(pt(100, 500), pt(500, 500)));
        let pin = Terminal {
            at: pt(900, 500),
            layer: 0,
            via: None,
        };
        assert!(anchored(&r, &[pin]));
    }

    #[test]
    fn held_metal_that_the_route_lost_is_not_anchored() {
        let mut r = hop();
        r.wires.push(low(pt(100, 500), pt(1500, 500)));
        assert!(anchored(&r, &[]));
        r.wires.retain(|w| w.layer == 0);
        assert!(!anchored(&r, &[]));
        let mut r = hop();
        r.wires.push(low(pt(100, 500), pt(1500, 500)));
        r.vias.pop();
        assert!(!anchored(&r, &[]));
    }

    #[test]
    fn a_wire_piece_inside_a_held_wire_is_held() {
        let h = held();
        let piece = RoutedWire {
            layer: 1,
            a: pt(600, 500),
            b: pt(800, 500),
        };
        assert!(h.wire(&piece));
        let other_layer = RoutedWire { layer: 0, ..piece };
        assert!(!h.wire(&other_layer));
        let beyond = RoutedWire {
            b: pt(1000, 500),
            ..piece
        };
        assert!(!h.wire(&beyond));
    }

    #[test]
    fn the_held_set_joins_the_metal_of_a_net_and_finds_it_by_net() {
        let a = held();
        let b = HeldNet {
            net: 3,
            route: RoutedNet {
                wires: vec![RoutedWire {
                    layer: 1,
                    a: pt(0, 0),
                    b: pt(100, 0),
                }],
                vias: Vec::new(),
            },
            shapes: Vec::new(),
        };
        let c = HeldNet { net: 1, ..held() };
        let h = Held::new(vec![a, b, c]);
        assert_eq!(h.nets().len(), 2);
        assert_eq!(h.of(3).unwrap().route.wires.len(), 2);
        assert!(h.of(2).is_none());
        assert_eq!(h.without(&[3]).nets().len(), 1);
    }
}
