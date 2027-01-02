//! Held metal: wires and vias of a net that the repair keeps while it routes the rest of the net
//! and the neighbours again. The antenna repair makes them (a hop to the layer above, which may
//! sit against the wiring of other nets) and hands them to the ECO route.
//!
//! The rules of a held piece:
//!
//! - Every plan that removes metal of its net leaves the piece (`plan_of_with`, the reset of the
//!   changed nets), and the loop removal never takes it (module `loops`).
//! - Other nets see it as a fixed shape of its net (`mark_engine`): they route around it and the
//!   repair never rips it for their sake.
//! - A changed net that starts again from nothing starts with its held pieces
//!   (`eco::start_routes`).
//! - At the end the pieces are checked (`HeldNet::anchored`): a hop end whose lower layer has
//!   no metal of the net is a stub, and the net is reported (`EcoReport::held_open`) so the
//!   caller can release the hold.
//!
//! Cost: a net with no held metal costs one binary search over the held nets; nothing else
//! reads the set.

use craft_core::geom::{Point, Rect};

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
    /// The held metal without the hops of `gone`: the held wires that a wire of `gone` lies on
    /// and the held vias that `gone` has. A hop that lost a wire but kept its vias stays.
    #[must_use]
    pub(crate) fn without(&self, gone: &RoutedNet) -> HeldNet {
        HeldNet {
            net: self.net,
            route: RoutedNet {
                wires: self
                    .route
                    .wires
                    .iter()
                    .filter(|h| !gone.wires.iter().any(|w| on_wire(h, w)))
                    .copied()
                    .collect(),
                vias: self
                    .route
                    .vias
                    .iter()
                    .filter(|v| !gone.vias.contains(v))
                    .copied()
                    .collect(),
            },
            shapes: self.shapes.clone(),
        }
    }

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

    /// How the hold stands in `route`: whole, open (a piece is missing, a hop end is a stub or
    /// has nothing at it, or the held metal floats), or bypassed (the metal of the net on the
    /// layer below the hop joins its two ends, so the hop cuts nothing).
    pub(crate) fn state(
        &self,
        input: &DetailedInput,
        kit: &super::graph::Kit<'_>,
        terminals: &[Terminal],
        route: &RoutedNet,
    ) -> Hold {
        if !self.anchored(input, kit, terminals, route)
            || !self.ends_ok(input, kit, route)
            || !self.joined(input, kit, terminals, route)
        {
            Hold::Open
        } else if self.bypassed(input, kit, terminals, route) {
            Hold::Bypassed
        } else {
            Hold::Whole
        }
    }

    /// True when both ends of every held wire have a via of the net that has the layer of the
    /// wire, or another wire of the net on that layer.
    fn ends_ok(
        &self,
        input: &DetailedInput,
        kit: &super::graph::Kit<'_>,
        route: &RoutedNet,
    ) -> bool {
        self.route.wires.iter().all(|h| {
            let lib = kit.layers[usize::from(h.layer)].lib;
            [h.a, h.b].into_iter().all(|p| {
                route.vias.iter().any(|v| {
                    let x = &input.vias[v.via as usize];
                    v.at == p && (x.bottom == lib || x.top == lib)
                }) || route
                    .wires
                    .iter()
                    .any(|w| w.layer == h.layer && !on_wire(h, w) && contains(w, p))
            })
        })
    }

    /// True when every held wire and via is joined to a terminal of the net.
    fn joined(
        &self,
        input: &DetailedInput,
        kit: &super::graph::Kit<'_>,
        terminals: &[Terminal],
        route: &RoutedNet,
    ) -> bool {
        if terminals.len() < 2 {
            return true;
        }
        let mut j = super::join(kit, input, terminals, route);
        let (t0, n) = (j.t0, j.parent.len());
        let mut roots: Vec<u32> = (t0..n).map(|k| j.parent.find(k as u32)).collect();
        roots.sort_unstable();
        let mut reached = |item: u32| roots.binary_search(&j.parent.find(item)).is_ok();
        let first = via_items(kit, input, route);
        self.route.wires.iter().all(|h| {
            route
                .wires
                .iter()
                .enumerate()
                .any(|(i, w)| overlaps(h, w) && reached(i as u32))
        }) && self.route.vias.iter().all(|v| {
            route
                .vias
                .iter()
                .position(|x| x == v)
                .and_then(|k| first[k])
                .is_none_or(&mut reached)
        })
    }

    /// True when, with the held wires of a layer taken out and the layers above the layer below
    /// it left out, the two ends of a held wire of the layer are joined. The metal that is left
    /// is the same for every held wire of one layer (a held wire is on a layer above it), so the
    /// net is joined once for each layer that holds a wire.
    fn bypassed(
        &self,
        input: &DetailedInput,
        kit: &super::graph::Kit<'_>,
        terminals: &[Terminal],
        route: &RoutedNet,
    ) -> bool {
        let mut layers: Vec<u8> = self.route.wires.iter().map(|h| h.layer).collect();
        layers.sort_unstable();
        layers.dedup();
        layers.into_iter().any(|layer| {
            let Some(low) = layer.checked_sub(1) else {
                return false;
            };
            let sub = RoutedNet {
                wires: route
                    .wires
                    .iter()
                    .filter(|w| w.layer <= low)
                    .copied()
                    .collect(),
                vias: route
                    .vias
                    .iter()
                    .filter(|v| via_layers(kit, input, v).all(|l| l <= usize::from(low)))
                    .copied()
                    .collect(),
            };
            let mut ts: Vec<Terminal> = terminals.to_vec();
            let at = ts.len();
            let held: Vec<&RoutedWire> = self
                .route
                .wires
                .iter()
                .filter(|h| h.layer == layer)
                .collect();
            for h in &held {
                for p in [h.a, h.b] {
                    ts.push(Terminal {
                        at: p,
                        layer: low,
                        via: None,
                    });
                }
            }
            let mut j = super::join(kit, input, &ts, &sub);
            (0..held.len()).any(|k| {
                let t = (j.t0 + at + 2 * k) as u32;
                j.parent.find(t) == j.parent.find(t + 1)
            })
        })
    }

    /// `route` with the metal on the layer below each held wire taken out between its ends, or
    /// `None` when the metal there is not a straight run that holds both ends. The caller checks
    /// that the net stays connected and the hold whole.
    pub(crate) fn cut_between_ends(&self, route: &RoutedNet) -> Option<RoutedNet> {
        let mut base = route.clone();
        base.wires.sort_unstable();
        base.wires.dedup();
        let mut r = base.clone();
        for h in &self.route.wires {
            let low = h.layer.checked_sub(1)?;
            let horizontal = h.a.y == h.b.y;
            let (a0, a1) = if horizontal {
                (h.a.x.min(h.b.x), h.a.x.max(h.b.x))
            } else {
                (h.a.y.min(h.b.y), h.a.y.max(h.b.y))
            };
            let line = if horizontal { h.a.y } else { h.a.x };
            let mut out: Vec<RoutedWire> = Vec::with_capacity(r.wires.len() + 1);
            for w in &r.wires {
                let on_line = if horizontal {
                    w.a.y == line && w.b.y == line
                } else {
                    w.a.x == line && w.b.x == line
                };
                if w.layer == low && on_line {
                    out.extend(without_span(w, horizontal, a0, a1));
                } else {
                    out.push(*w);
                }
            }
            r.wires = out;
        }
        r.wires.sort_unstable();
        r.wires.dedup();
        (r != base).then_some(r)
    }
}

/// How the held metal of a net stands in a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hold {
    /// All of it is there, both ends of each hop are anchored and the metal is joined to a pin.
    Whole,
    /// A piece is missing or floats, or a hop end is a stub.
    Open,
    /// Metal of the net on the layer below the hop joins its ends: the hop cuts nothing.
    Bypassed,
}

/// True when the closed centre line of `w` holds `p`.
fn contains(w: &RoutedWire, p: Point) -> bool {
    w.a.x.min(w.b.x) <= p.x
        && p.x <= w.a.x.max(w.b.x)
        && w.a.y.min(w.b.y) <= p.y
        && p.y <= w.a.y.max(w.b.y)
}

/// True when `a` and `b` are on one layer and line and their spans meet.
fn overlaps(a: &RoutedWire, b: &RoutedWire) -> bool {
    a.layer == b.layer
        && if a.a.y == a.b.y {
            b.a.y == b.b.y
                && a.a.y == b.a.y
                && a.a.x.min(a.b.x) <= b.a.x.max(b.b.x)
                && b.a.x.min(b.b.x) <= a.a.x.max(a.b.x)
        } else {
            b.a.x == b.b.x
                && a.a.x == b.a.x
                && a.a.y.min(a.b.y) <= b.a.y.max(b.b.y)
                && b.a.y.min(b.b.y) <= a.a.y.max(a.b.y)
        }
}

/// The pieces of `w` that lie outside the open span (`a0`, `a1`) along its axis.
fn without_span(w: &RoutedWire, horizontal: bool, a0: i32, a1: i32) -> Vec<RoutedWire> {
    let (lo, hi) = if horizontal {
        (w.a.x.min(w.b.x), w.a.x.max(w.b.x))
    } else {
        (w.a.y.min(w.b.y), w.a.y.max(w.b.y))
    };
    if hi <= a0 || lo >= a1 {
        return vec![*w];
    }
    let at = |u: i32| {
        if horizontal {
            Point { x: u, y: w.a.y }
        } else {
            Point { x: w.a.x, y: u }
        }
    };
    let mut out = Vec::new();
    if lo < a0 {
        out.push(RoutedWire {
            layer: w.layer,
            a: at(lo),
            b: at(a0),
        });
    }
    if hi > a1 {
        out.push(RoutedWire {
            layer: w.layer,
            a: at(a1),
            b: at(hi),
        });
    }
    out
}

/// The layers of the router (indexes) that a via touches.
fn via_layers<'k>(
    kit: &'k super::graph::Kit<'_>,
    input: &'k DetailedInput,
    v: &RoutedVia,
) -> impl Iterator<Item = usize> + 'k {
    let x = &input.vias[v.via as usize];
    let (b, t) = (x.bottom, x.top);
    kit.layers
        .iter()
        .enumerate()
        .filter(move |(_, l)| l.lib == b || l.lib == t)
        .map(|(i, _)| i)
}

/// The first item of each via of `route` in the joined shapes of `super::join` (its pads come
/// after the wires, in the order of the vias), `None` for a via with no pad on a layer of the
/// router.
fn via_items(
    kit: &super::graph::Kit<'_>,
    input: &DetailedInput,
    route: &RoutedNet,
) -> Vec<Option<u32>> {
    let mut next = route.wires.len() as u32;
    route
        .vias
        .iter()
        .map(|v| {
            let x = &input.vias[v.via as usize];
            let mut first = None;
            for info in &kit.layers {
                if (info.lib == x.bottom || info.lib == x.top)
                    && super::window::via_pad(input, v.via, info.lib, v.at).is_some()
                {
                    first.get_or_insert(next);
                    next += 1;
                }
            }
            first
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::pins::tests::{input, kit, tech};
    use super::{Held, HeldNet, Hold};
    use crate::detailed::{RoutedNet, RoutedVia, RoutedWire, Terminal};
    use craft_core::geom::Point;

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

    fn pin(x: i32) -> Terminal {
        Terminal {
            at: pt(x, 500),
            layer: 0,
            via: None,
        }
    }

    fn state(h: &HeldNet, route: &RoutedNet, terminals: &[Terminal]) -> Hold {
        let t = tech();
        let i = input();
        let k = kit(&t, &i);
        h.state(&i, &k, terminals, route)
    }

    /// The hop with the metal below its two ends, which does not join the ends.
    fn hop_with_both_ends() -> RoutedNet {
        let mut r = hop();
        r.wires.push(low(pt(100, 500), pt(500, 500)));
        r.wires.push(low(pt(900, 500), pt(1500, 500)));
        r
    }

    #[test]
    fn a_hop_with_metal_below_both_ends_joined_to_the_pins_and_cutting_the_metal_is_whole() {
        assert_eq!(
            state(&held(), &hop_with_both_ends(), &[pin(100), pin(1500)]),
            Hold::Whole
        );
    }

    #[test]
    fn metal_below_the_hop_that_joins_its_ends_is_a_bypass() {
        let mut r = hop_with_both_ends();
        r.wires.push(low(pt(500, 500), pt(900, 500)));
        assert_eq!(state(&held(), &r, &[pin(100), pin(1500)]), Hold::Bypassed);
    }

    #[test]
    fn a_bypass_of_the_second_of_two_hops_on_one_layer_is_found() {
        // Hops at y = 500 and y = 1500; the metal below joins the ends of the second only.
        let hop_at = |y: i32| {
            let mut r = hop();
            for w in &mut r.wires {
                w.a.y = y;
                w.b.y = y;
            }
            for v in &mut r.vias {
                v.at.y = y;
            }
            r
        };
        let (a, b) = (hop_at(500), hop_at(1500));
        let mut both = RoutedNet {
            wires: [a.wires.clone(), b.wires.clone()].concat(),
            vias: [a.vias.clone(), b.vias.clone()].concat(),
        };
        both.wires.sort_unstable();
        both.vias.sort_unstable();
        let held = HeldNet {
            net: 3,
            route: both.clone(),
            shapes: Vec::new(),
        };
        for y in [500, 1500] {
            both.wires.push(low(pt(100, y), pt(500, y)));
            both.wires.push(low(pt(900, y), pt(1500, y)));
        }
        let at = |x, y| Terminal {
            at: pt(x, y),
            layer: 0,
            via: None,
        };
        let pins = [at(100, 500), at(1500, 500), at(100, 1500), at(1500, 1500)];
        assert_eq!(state(&held, &both, &pins), Hold::Whole);
        both.wires.push(low(pt(500, 1500), pt(900, 1500)));
        assert_eq!(state(&held, &both, &pins), Hold::Bypassed);
    }

    #[test]
    fn held_metal_that_no_pin_reaches_is_open() {
        // Every piece is there and anchored, and the pins are somewhere else.
        let far = Terminal {
            at: pt(1900, 1900),
            layer: 0,
            via: None,
        };
        assert_eq!(
            state(&held(), &hop_with_both_ends(), &[far, far]),
            Hold::Open
        );
    }

    #[test]
    fn a_held_wire_with_no_via_or_metal_at_one_end_is_open() {
        // The held metal is the wire and the via at its first end only, and the pins are on the
        // metal below that end: the wire is joined to them and anchored there, and its other end
        // hangs in the air.
        let mut h = held();
        h.route.vias.truncate(1);
        let mut r = RoutedNet {
            wires: hop().wires,
            vias: vec![RoutedVia {
                via: 1,
                at: pt(500, 500),
            }],
        };
        r.wires.push(low(pt(100, 500), pt(500, 500)));
        assert_eq!(state(&h, &r, &[pin(100), pin(500)]), Hold::Open);
    }

    #[test]
    fn the_cut_between_the_ends_takes_the_metal_below_out_and_keeps_the_pieces_beside_it() {
        let mut r = hop_with_both_ends();
        r.wires.push(low(pt(500, 500), pt(900, 500)));
        r.wires.sort_unstable();
        let cut = held().cut_between_ends(&r).unwrap();
        let mut want = hop_with_both_ends().wires;
        want.sort_unstable();
        assert_eq!(cut.wires, want);
        assert!(held().cut_between_ends(&hop_with_both_ends()).is_none());
    }
}
