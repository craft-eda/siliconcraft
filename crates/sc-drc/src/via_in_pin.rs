//! Pins with `LEF58_VIAINPINONLY`: a pin of that kind is connected by a via with a cut inside
//! its shapes only, never by a planar connection (LEF/DEF 5.8, November 2024, Via In Pin Only
//! Rule).
//!
//! [`cut_inside`] is the one definition of a cut inside the shapes of a pin, for the check here
//! and for pin access and the router.
//!
//! **The check.** Per signal pin with the property that has a net (per port, for a pin that must
//! be joined), and per routing layer with shapes of the pin: the routed metal of the net on the
//! layer that touches the pin, and all routed metal of the layer that touches that. This is the
//! planar metal of the connection. It breaks the rule when
//!
//! - a rectangle of it holds the centre of cuts, and none of these cuts is inside the pin (its
//!   shapes on the layer below or above the cut, [`cut_in_pin`]): a via beside the pin that is
//!   reached on the layer of the pin; or
//! - it touches another pin or port of the net that does not touch this pin itself.
//!
//! Metal that does neither connects nothing: the pad of a via with a cut inside the pin, and a
//! patch of wire from such a pad (minimum area, line end enclosure).
//!
//! Only the nets with such a pin are read, each on its own and in parallel.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_core::dsu::Dsu;
use craft_core::geom::{Dbu, Point, Rect};
use craft_core::id::{NetId, PinId};
use craft_db::library::{LayerKind, MasterPin, PinUse};
use craft_db::{Design, LibSet};
use craft_kernel::try_map;

use crate::antenna::union::pairs_within;
use crate::extract::io_pin_shape;
use crate::ports::{metal_of, nets_with, placed_pin};
use crate::rules::Tech;
use crate::shape::{Owner, Shape};
use crate::violation::{Rule, Violation};

/// True when every point of `r` lies in a rectangle of `by`.
#[must_use]
pub fn covered(r: Rect, by: &[Rect]) -> bool {
    let rect = |x0, y0, x1, y1| Rect {
        lo: Point { x: x0, y: y0 },
        hi: Point { x: x1, y: y1 },
    };
    // What is left of `r`, as rectangles with an area.
    let mut left = vec![r];
    for &b in by {
        let mut next = Vec::new();
        for p in left {
            if p.lo.x >= b.hi.x || b.lo.x >= p.hi.x || p.lo.y >= b.hi.y || b.lo.y >= p.hi.y {
                next.push(p);
                continue;
            }
            let (x0, x1) = (p.lo.x.max(b.lo.x), p.hi.x.min(b.hi.x));
            if p.lo.x < x0 {
                next.push(rect(p.lo.x, p.lo.y, x0, p.hi.y));
            }
            if x1 < p.hi.x {
                next.push(rect(x1, p.lo.y, p.hi.x, p.hi.y));
            }
            if p.lo.y < b.lo.y {
                next.push(rect(x0, p.lo.y, x1, b.lo.y));
            }
            if b.hi.y < p.hi.y {
                next.push(rect(x0, b.hi.y, x1, p.hi.y));
            }
        }
        left = next;
        if left.is_empty() {
            return true;
        }
    }
    false
}

/// True when the cut `cut` is inside the shapes `pin` of a pin on a metal layer next to it, of
/// minimum width `min_width`: the shapes cover the cut. A square cut wider than `min_width` is
/// inside when the shapes cover one of the two rectangles about its centre that are the cut
/// size along one axis and `min_width` along the other (LEF/DEF 5.8, Via In Pin Only Rule).
#[must_use]
pub fn cut_inside(cut: Rect, min_width: Dbu, pin: &[Rect]) -> bool {
    let (w, h) = (cut.hi.x - cut.lo.x, cut.hi.y - cut.lo.y);
    if w != h || w <= min_width {
        return covered(cut, pin);
    }
    // `min_width` about the centre of `lo..hi`, rounded outwards.
    let narrow = |lo: Dbu, hi: Dbu| {
        let twice = lo + hi;
        (
            (twice - min_width).div_euclid(2),
            (twice + min_width + 1).div_euclid(2),
        )
    };
    let (x0, x1) = narrow(cut.lo.x, cut.hi.x);
    let (y0, y1) = narrow(cut.lo.y, cut.hi.y);
    let along_x = Rect {
        lo: Point { x: cut.lo.x, y: y0 },
        hi: Point { x: cut.hi.x, y: y1 },
    };
    let along_y = Rect {
        lo: Point { x: x0, y: cut.lo.y },
        hi: Point { x: x1, y: cut.hi.y },
    };
    covered(along_x, pin) || covered(along_y, pin)
}

/// True when a cut that joins the metal layers `metals` is inside a pin of `shapes`: its shapes
/// on the layer below or above the cut hold it ([`cut_inside`]). `min_width` gives the minimum
/// width of a layer.
#[must_use]
pub fn cut_in_pin(
    cut: Rect,
    metals: [u16; 2],
    shapes: &[(u16, Rect)],
    min_width: impl Fn(u16) -> Dbu,
) -> bool {
    metals.into_iter().any(|l| {
        let on: Vec<Rect> = shapes.iter().filter(|s| s.0 == l).map(|s| s.1).collect();
        !on.is_empty() && cut_inside(cut, min_width(l), &on)
    })
}

/// The signal pin has the property.
fn via_only(p: &MasterPin) -> bool {
    p.via_in_pin_only && !matches!(p.use_, PinUse::Power | PinUse::Ground)
}

/// One port of a pin, or one other pin of a net.
struct Terminal {
    shapes: Vec<(u16, Rect)>,
    via_only: bool,
}

fn terminals_of(d: &Design, libs: &LibSet, pins: &[PinId], io: &[u32]) -> Vec<Terminal> {
    let mut out = Vec::new();
    for &pin in pins {
        let Some(p) = placed_pin(d, libs, pin) else {
            continue;
        };
        for group in p.mp.ports() {
            out.push(Terminal {
                shapes: group.iter().filter_map(|s| p.place(s)).collect(),
                via_only: via_only(p.mp),
            });
        }
    }
    for &r in io {
        if let Some((layer, rect, _)) = io_pin_shape(d, r, || {}) {
            out.push(Terminal {
                shapes: vec![(layer, rect)],
                via_only: false,
            });
        }
    }
    out
}

/// The cut layer next to routing layer `l` below (`up` false) or above it.
fn cut_layer(libs: &LibSet, l: usize, up: bool) -> Option<u16> {
    let layers = libs.layers();
    let next = |i: &usize| {
        matches!(
            layers.get(*i).map(|x| x.kind),
            Some(LayerKind::Routing | LayerKind::Cut)
        )
    };
    let i = if up {
        (l + 1..layers.len()).find(next)
    } else {
        (0..l).rev().find(next)
    }?;
    (layers[i].kind == LayerKind::Cut)
        .then(|| u16::try_from(i).ok())
        .flatten()
}

/// The routing layer past the cut layer `c`, away from the side `up` says it was found on.
fn metal_next(libs: &LibSet, c: usize, up: bool) -> Option<u16> {
    let routing = |i: &usize| {
        libs.layers()
            .get(*i)
            .is_some_and(|x| x.kind == LayerKind::Routing)
    };
    let i = if up {
        (c + 1..libs.layers().len()).find(routing)
    } else {
        (0..c).rev().find(routing)
    }?;
    u16::try_from(i).ok()
}

/// What touches what on one routing layer of a net. A part is a set of touching rectangles of
/// routed metal.
#[derive(Default)]
struct Meet {
    /// Per terminal the parts that touch its shapes.
    touched: BTreeMap<usize, BTreeSet<u32>>,
    /// Per part the terminals whose shapes it touches.
    pins: BTreeMap<u32, BTreeSet<usize>>,
    /// The pairs of terminals whose shapes touch each other, the smaller first.
    direct: BTreeSet<(usize, usize)>,
    /// Per part, for each rectangle that holds the centre of cuts, those cuts.
    vias: BTreeMap<u32, Vec<Vec<usize>>>,
}

/// One sweep over the metal, the cut centres and the pin shapes of `layer`: time grows with the
/// pairs that touch.
fn meet(layer: u16, metal: &[Rect], cuts: &[(Rect, [u16; 2])], terminals: &[Terminal]) -> Meet {
    let n = metal.len();
    let mut rects = metal.to_vec();
    rects.extend(cuts.iter().map(|c| {
        let at = centre(c.0);
        Rect { lo: at, hi: at }
    }));
    let first_pin = rects.len();
    let mut terminal_of = Vec::new();
    for (k, t) in terminals.iter().enumerate() {
        for s in t.shapes.iter().filter(|s| s.0 == layer) {
            rects.push(s.1);
            terminal_of.push(k);
        }
    }
    let mut parts = Dsu::new(n);
    let mut on_pin: Vec<(usize, usize)> = Vec::new();
    let mut on_cut: Vec<(usize, usize)> = Vec::new();
    let mut out = Meet::default();
    pairs_within(&rects, |a, b| {
        let (a, b) = (a.min(b), a.max(b));
        if b < n {
            parts.union(index(a), index(b));
        } else if a < n && b < first_pin {
            on_cut.push((a, b - n));
        } else if a < n {
            on_pin.push((a, terminal_of[b - first_pin]));
        } else if a >= first_pin {
            let (j, k) = (terminal_of[a - first_pin], terminal_of[b - first_pin]);
            out.direct.insert((j.min(k), j.max(k)));
        }
    });
    for (i, k) in on_pin {
        let p = parts.find(index(i));
        out.touched.entry(k).or_default().insert(p);
        out.pins.entry(p).or_default().insert(k);
    }
    on_cut.sort_unstable();
    for held in on_cut.chunk_by(|a, b| a.0 == b.0) {
        let p = parts.find(index(held[0].0));
        out.vias
            .entry(p)
            .or_default()
            .push(held.iter().map(|h| h.1).collect());
    }
    out
}

#[cfg(test)]
thread_local! {
    /// The pins and via pads that the checks of the terminals looked at, on this thread.
    static LOOKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts one look of the check of a terminal at a pin or at a via pad, in tests only.
#[inline]
fn looked() {
    #[cfg(test)]
    LOOKED.with(|c| c.set(c.get() + 1));
}

/// The violations of net `net`: `routed` its wires and vias.
fn broken_of(
    libs: &LibSet,
    tech: &Tech,
    net: u32,
    terminals: &[Terminal],
    routed: &[(u16, Rect)],
) -> Vec<Violation> {
    let mut by_layer: BTreeMap<u16, Vec<Rect>> = BTreeMap::new();
    for &(l, r) in routed {
        by_layer.entry(l).or_default().push(r);
    }
    let mut out = Vec::new();
    // The layers of the terminals with the property, and the parts of the routed metal there.
    let layers: BTreeSet<u16> = terminals
        .iter()
        .filter(|t| t.via_only)
        .flat_map(|t| t.shapes.iter().map(|s| s.0))
        .collect();
    for layer in layers {
        let l = usize::from(layer);
        if libs
            .layers()
            .get(l)
            .is_none_or(|x| x.kind != LayerKind::Routing)
        {
            continue;
        }
        let Some(metal) = by_layer.get(&layer) else {
            continue;
        };
        // The cuts next to the layer, each with the metal layers it joins.
        let cuts: Vec<(Rect, [u16; 2])> = [false, true]
            .into_iter()
            .filter_map(|up| {
                let c = cut_layer(libs, l, up)?;
                let other = metal_next(libs, usize::from(c), up)?;
                Some((c, [layer, other]))
            })
            .flat_map(|(c, metals)| {
                let on = by_layer.get(&c).into_iter().flatten();
                on.map(move |&r| (r, metals))
            })
            .collect();
        let min_width = |l: u16| {
            let l = usize::from(l);
            tech.min_width(l).unwrap_or(libs.layers()[l].width)
        };
        let meet = meet(layer, metal, &cuts, terminals);
        for (k, t) in terminals.iter().enumerate().filter(|(_, t)| t.via_only) {
            let mut all: Option<Rect> = None;
            for s in t.shapes.iter().filter(|s| s.0 == layer) {
                all = Some(all.map_or(s.1, |a| a.union(&s.1)));
            }
            let Some(all) = all else {
                continue;
            };
            let Some(touched) = meet.touched.get(&k) else {
                continue;
            };
            // Another pin on the planar metal, first: a part with many pins is not read again
            // for every one of them.
            let other_pin = touched.iter().any(|p| {
                meet.pins.get(p).is_some_and(|on| {
                    on.iter().any(|&j| {
                        looked();
                        j != k && !meet.direct.contains(&(j.min(k), j.max(k)))
                    })
                })
            });
            let via_outside = || {
                touched.iter().any(|p| {
                    meet.vias.get(p).is_some_and(|pads| {
                        pads.iter().any(|held| {
                            looked();
                            !held.iter().any(|&c| {
                                let (cut, metals) = cuts[c];
                                cut_in_pin(cut, metals, &t.shapes, min_width)
                            })
                        })
                    })
                })
            };
            if other_pin || via_outside() {
                out.push(Violation {
                    layer,
                    rect: all,
                    rule: Rule::ViaInPin,
                    owners: [Some(Owner::Net(net)), None],
                    measure: None,
                });
            }
        }
    }
    out
}

fn centre(r: Rect) -> Point {
    Point {
        x: i32::midpoint(r.lo.x, r.hi.x),
        y: i32::midpoint(r.lo.y, r.hi.y),
    }
}

fn index(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// One [`Rule::ViaInPin`] violation per pin (port) with the property and routing layer where
/// the routed metal of `shapes` breaks the rule, in the order of the nets. `shapes` are those
/// of [`crate::extract::shapes_of`] for `d`. Time and memory grow with the shapes of the nets
/// that have such a pin; nothing is read when no cell of the library has one.
///
/// # Errors
/// The first error of a task (none today).
pub fn broken_pins(
    d: &Design,
    libs: &LibSet,
    tech: &Tech,
    shapes: &[Shape],
) -> Result<Vec<Violation>, Diagnostic> {
    let nets = nets_with(d, libs, via_only)?;
    if nets.is_empty() {
        return Ok(Vec::new());
    }
    let (routed, io) = metal_of(d, &nets, shapes)?;
    let net_pins = d.net_pins();
    let found = try_map(&nets, |k, &net| {
        let row = NetId::new(net).index();
        let terminals = terminals_of(d, libs, net_pins.row(row), &io[k]);
        Ok(broken_of(libs, tech, net, &terminals, &routed[k]))
    })?;
    Ok(found.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use craft_core::geom::{Point, Rect};
    use craft_db::LibSet;
    use craft_db::LoadedLib;
    use craft_db::library::{
        DelayKind, DesignRules, Direction, Layer, LayerKind, Library, RouteRules, Thresholds,
        WireLoads,
    };

    use super::{LOOKED, Terminal, broken_of, covered, cut_inside};
    use crate::rules::Tech;

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    #[test]
    fn the_union_of_rectangles_covers_what_no_one_of_them_covers() {
        let two = [rect(0, 0, 60, 100), rect(40, 0, 100, 100)];
        assert!(covered(rect(20, 10, 80, 90), &two));
        assert!(covered(rect(0, 0, 100, 100), &two));
        // A gap of one unit between them.
        let gap = [rect(0, 0, 50, 100), rect(51, 0, 100, 100)];
        assert!(!covered(rect(20, 10, 80, 90), &gap));
        assert!(!covered(rect(20, 10, 101, 90), &two));
        assert!(!covered(rect(0, 0, 10, 10), &[]));
        // An L: the corner it leaves out is not covered.
        let l = [rect(0, 0, 100, 40), rect(0, 0, 40, 100)];
        assert!(covered(rect(0, 0, 40, 100), &l));
        assert!(!covered(rect(30, 30, 50, 50), &l));
    }

    #[test]
    fn a_cut_no_wider_than_the_layer_is_inside_when_the_pin_covers_it() {
        let bar = [rect(0, 0, 100, 1000)];
        assert!(cut_inside(rect(0, 200, 100, 300), 100, &bar));
        assert!(!cut_inside(rect(1, 200, 101, 300), 100, &bar));
        // A cut that is not square has no second form.
        assert!(!cut_inside(rect(-10, 200, 110, 300), 100, &bar));
    }

    /// The cut is 150 square and the layer 100 wide: one of the two rectangles of 150 by 100
    /// about its centre has to be covered.
    #[test]
    fn a_square_cut_wider_than_the_layer_is_inside_by_one_of_two_expansions() {
        // A bar along y, as wide as the layer: the expansion that is 150 along y fits.
        let upright = [rect(0, 0, 100, 1000)];
        assert!(cut_inside(rect(-25, 200, 125, 350), 100, &upright));
        // A bar along x: the expansion that is 150 along x fits.
        let flat = [rect(0, 0, 1000, 100)];
        assert!(cut_inside(rect(200, -25, 350, 125), 100, &flat));
        // Off the centre line of the bar by one unit: neither fits.
        assert!(!cut_inside(rect(-24, 200, 126, 350), 100, &upright));
        assert!(!cut_inside(rect(200, -24, 350, 126), 100, &flat));
        // Past the end of the bar: the long side does not fit.
        assert!(!cut_inside(rect(-25, 900, 125, 1050), 100, &upright));
        // A bar narrower than the layer holds neither.
        assert!(!cut_inside(
            rect(-25, 200, 125, 350),
            100,
            &[rect(0, 0, 90, 1000)]
        ));
    }

    /// A net of `pins` pins that only a via may reach, bars of m1 1000 apart, with the routed
    /// metal `routed`: the violations, and what the checks of the terminals looked at.
    fn check(pins: i32, routed: &[(u16, Rect)]) -> (usize, u64) {
        let terminals: Vec<Terminal> = (0..pins)
            .map(|i| Terminal {
                shapes: vec![(0, rect(i * 1000, 0, i * 1000 + 200, 100))],
                via_only: true,
            })
            .collect();
        let libs = libs();
        let (tech, _) = Tech::new(libs.layers(), &[], 1000, 0);
        LOOKED.with(|c| c.set(0));
        let found = broken_of(&libs, &tech, 0, &terminals, routed).len();
        (found, LOOKED.with(std::cell::Cell::get))
    }

    /// The looks grow with the pins of a net, not with their square: 400 pins, on one wire
    /// (each breaks the rule) and each under a via of its own (none does).
    #[test]
    fn the_work_of_the_check_grows_with_the_pins_of_a_net_not_their_square() {
        const PINS: i32 = 400;
        let bound = 3 * u64::from(PINS.unsigned_abs());
        let wire = [(0, rect(0, 0, PINS * 1000, 100))];
        let (found, looks) = check(PINS, &wire);
        assert_eq!(found, 400);
        assert!((1..=bound).contains(&looks), "one wire: {looks} looks");
        let vias: Vec<(u16, Rect)> = (0..PINS)
            .flat_map(|i| {
                let x = i * 1000 + 50;
                let pad = rect(x, 0, x + 100, 100);
                [(0, pad), (1, rect(x + 20, 20, x + 80, 80)), (2, pad)]
            })
            .collect();
        let (found, looks) = check(PINS, &vias);
        assert_eq!(found, 0);
        assert!((1..=bound).contains(&looks), "a via each: {looks} looks");
    }

    /// m1, v1 and m2, 100 wide.
    fn libs() -> LibSet {
        let layer = |name: &str, kind, direction| Layer {
            masks: None,
            name: name.to_owned(),
            kind,
            direction,
            pitch: Point { x: 200, y: 200 },
            offset: Point { x: 0, y: 0 },
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        };
        let library = Library {
            fixed_mask: false,
            mask_shift: Vec::new(),
            rcx_rules: None,
            rc_model: None,
            extra: craft_db::library::LibraryExtra::default(),
            route: RouteRules::default(),
            name: "t".into(),
            dbu_per_micron: 1000,
            manufacturing_grid: 0,
            delay: DelayKind::Liberty,
            ref_slew: None,
            thresholds: Thresholds::default(),
            design_rules: DesignRules::default(),
            wire_loads: WireLoads::default(),
            nom_voltage_v: None,
            operating_conditions: Vec::new(),
            default_operating_conditions: None,
            source_units: None,
            inputs: Vec::new(),
            layers: vec![
                layer("m1", LayerKind::Routing, Some(Direction::Horizontal)),
                layer("v1", LayerKind::Cut, None),
                layer("m2", LayerKind::Routing, Some(Direction::Vertical)),
            ],
            sites: Vec::new(),
            masters: Vec::new(),
            families: Vec::new(),
            footprints: Vec::new(),
        };
        LibSet::from_libraries(
            "tt",
            vec![LoadedLib {
                path: "t.sclib".into(),
                digest: [0; 32],
                library: std::sync::Arc::new(library),
            }],
        )
        .unwrap()
    }
}
