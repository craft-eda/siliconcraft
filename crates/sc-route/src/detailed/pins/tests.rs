use craft_core::geom::{Point, Rect};
use craft_db::library::{Layer, LayerKind, LayerRules, Spacing, SpacingRule};
use sc_drc::Tech;

use super::super::graph::{
    EMPTY, FIXED, Kit, LayerInfo, LayerUse, OBSTRUCT, PairVia, WindowGraph, pin_mark, supply_mark,
};
use super::super::{DetailedInput, DetailedLayer, Terminal};
use crate::access::{AccessVia, Piece};

pub(crate) fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect {
        lo: Point { x: x0, y: y0 },
        hi: Point { x: x1, y: y1 },
    }
}

/// `li` (0, vertical, below the range), `mcon` (1), `m1` (2, horizontal), `v1` (3), `m2` (4).
pub(crate) fn tech() -> Tech {
    tech_with(|_| {})
}

/// [`tech`] with what `f` sets in the rules.
fn tech_with(f: impl FnOnce(&mut [LayerRules])) -> Tech {
    let l = |name: &str, kind, direction| Layer {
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
    use craft_db::library::Direction::{Horizontal, Vertical};
    let layers = vec![
        l("li", LayerKind::Routing, Some(Vertical)),
        l("mcon", LayerKind::Cut, None),
        l("m1", LayerKind::Routing, Some(Horizontal)),
        l("v1", LayerKind::Cut, None),
        l("m2", LayerKind::Routing, Some(Vertical)),
    ];
    let mut rules = vec![LayerRules::default(); 5];
    for r in &mut rules {
        r.spacing.push(Spacing {
            min: 100,
            rule: SpacingRule::Plain,
        });
    }
    f(&mut rules);
    Tech::new(&layers, &rules, 1000, 1).0
}

pub(crate) fn input() -> DetailedInput {
    let pad = |lib| Piece {
        layer: lib,
        rect: rect(-50, -50, 50, 50),
    };
    let cut = |lib| Piece {
        layer: lib,
        rect: rect(-30, -30, 30, 30),
    };
    let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
    let layer = |lib, horizontal| DetailedLayer {
        lib,
        horizontal,
        width: 100,
        tracks: tracks.clone(),
    };
    let via = |name: &str, b, c, t| AccessVia {
        name: name.to_owned(),
        default: true,
        generated: false,
        bottom: b,
        cut: c,
        top: t,
        pieces: vec![pad(b), cut(c), pad(t)],
    };
    DetailedInput {
        held: crate::detailed::held::Held::default(),
        xs: vec![0, 2000],
        ys: vec![0, 2000],
        layers: vec![layer(2, true), layer(4, false)],
        pin_layers: vec![layer(0, false)],
        vias: vec![via("mcon", 0, 1, 2), via("v1", 2, 3, 4)],
        nets: Vec::new(),
        masks: crate::masks::WireMasks::default(),
    }
}

pub(crate) fn kit<'a>(t: &'a Tech, i: &'a DetailedInput) -> Kit<'a> {
    let info = |k: usize| LayerInfo {
        lib: i.layers[k].lib,
        horizontal: i.layers[k].horizontal,
        width: 100,
        tracks: i.layers[k].tracks.clone(),
        layer_pitch: 200,
        wrong_way: false,
    };
    Kit {
        layers: vec![info(0), info(1)],
        pairs: vec![PairVia {
            via: 1,
            cut_lib: 3,
            bottom: rect(-50, -50, 50, 50),
            cut: rect(-30, -30, 30, 30),
            top: rect(-50, -50, 50, 50),
        }],
        xs: &i.xs,
        ys: &i.ys,
        pitch: 200,
        tech: t,
        extent: 50,
        masks: &crate::masks::NO_MASKS,
    }
}

pub(crate) fn graph(kit: &Kit<'_>) -> WindowGraph {
    let uses: Vec<LayerUse> = (0..2)
        .map(|_| LayerUse {
            forced: Vec::new(),
            coords: Vec::new(),
        })
        .collect();
    WindowGraph::build(kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses)
}

pub(crate) fn term(x: i32, y: i32) -> Terminal {
    Terminal {
        at: Point { x, y },
        layer: 0,
        via: Some(0),
    }
}

/// A graph with the access point at (500, 500) of net 1, and the pin node of it.
fn one_pin<T>(f: impl FnOnce(&Kit<'_>, &mut WindowGraph, u32) -> T) -> T {
    let (t, i) = (tech(), input());
    let kit = kit(&t, &i);
    let mut g = graph(&kit);
    let k = g.add_pin(&kit, &i, 1, &term(500, 500)).unwrap();
    f(&kit, &mut g, k)
}

#[test]
fn every_access_point_is_a_pin_node_under_its_grid_node_and_made_once() {
    let (t, i) = (tech(), input());
    let kit = kit(&t, &i);
    let mut g = graph(&kit);
    let a = g.add_pin(&kit, &i, 1, &term(500, 500)).unwrap();
    let b = g.add_pin(&kit, &i, 1, &term(700, 500)).unwrap();
    assert_ne!(a, b);
    assert_eq!(g.add_pin(&kit, &i, 1, &term(500, 500)), Some(a));
    assert_eq!(g.pins.nodes.len(), 2);
    assert_eq!(
        g.pins.nodes[a as usize].node,
        g.grid_node(&kit, 0, Point { x: 500, y: 500 }).unwrap()
    );
    assert_eq!(g.marks.pin.len(), 2);
    // A point with no via has no pin node.
    let planar = Terminal {
        via: None,
        ..term(500, 500)
    };
    assert_eq!(g.add_pin(&kit, &i, 1, &planar), None);
}

#[test]
fn a_point_off_the_tracks_of_either_layer_of_its_via_is_off_grid() {
    let (t, i) = (tech(), input());
    let kit = kit(&t, &i);
    let mut uses: Vec<LayerUse> = (0..2)
        .map(|_| LayerUse {
            forced: Vec::new(),
            coords: Vec::new(),
        })
        .collect();
    for p in [(550, 500), (500, 550)] {
        super::super::window::force_point(&kit, &mut uses, 0, Point { x: p.0, y: p.1 });
    }
    let mut g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
    // Tracks are at 100 + 200 k.
    let on = g.add_pin(&kit, &i, 1, &term(500, 500)).unwrap();
    // x off the track of the layer below (vertical: x is across).
    let off_below = g.add_pin(&kit, &i, 1, &term(550, 500)).unwrap();
    // y off the track of the layer above (horizontal: y is across).
    let off_above = g.add_pin(&kit, &i, 1, &term(500, 550)).unwrap();
    assert!(!g.pins.nodes[on as usize].off_grid);
    assert!(g.pins.nodes[off_below as usize].off_grid);
    assert!(g.pins.nodes[off_above as usize].off_grid);
}

#[test]
fn metal_of_another_net_marks_the_via_of_a_pin_node_on_the_bottom_the_cut_and_the_top() {
    // Each pad is 450..550 about the point; a shape of net 7 touching it short-marks.
    for (lib, cut) in [(0u16, false), (1, true), (2, false)] {
        one_pin(|kit, g, k| {
            // The cut pad is 470..530: the rectangle overlaps it.
            let r = if cut {
                rect(500, 450, 650, 550)
            } else {
                rect(550, 450, 650, 550)
            };
            g.mark_pins(kit, lib, r, 7, cut);
            let m = g.marks.pin[k as usize];
            assert_eq!(m.short, 7, "lib {lib}");
            assert_eq!(m.space, 7, "lib {lib}");
        });
    }
    one_pin(|kit, g, k| {
        // 60 away: spacing only; far away: nothing more.
        g.mark_pins(kit, 0, rect(610, 450, 710, 550), 7, false);
        let m = g.marks.pin[k as usize];
        assert_eq!((m.short, m.space), (EMPTY, 7));
        g.mark_pins(kit, 0, rect(900, 450, 1000, 550), 8, false);
        assert_eq!(g.marks.pin[k as usize].space, 7);
    });
}

#[test]
fn fixed_shapes_leave_no_mark_on_a_pin_node() {
    one_pin(|kit, g, k| {
        for owner in [FIXED, pin_mark(7), supply_mark(7), OBSTRUCT] {
            g.mark_pins(kit, 2, rect(500, 450, 600, 550), owner, false);
        }
        let m = g.marks.pin[k as usize];
        assert_eq!((m.short, m.space), (EMPTY, EMPTY));
    });
}

#[test]
fn the_marks_of_a_pin_node_do_not_depend_on_the_order_of_the_shapes() {
    let shapes = [
        (0u16, rect(550, 450, 650, 550), 7u32),
        (2, rect(550, 450, 650, 550), 8),
        (2, rect(0, 0, 100, 100), 9),
        (0, rect(430, 560, 470, 700), 7),
    ];
    let run = |order: &[usize]| {
        one_pin(|kit, g, k| {
            for &o in order {
                let (lib, r, owner) = shapes[o];
                g.mark_pins(kit, lib, r, owner, false);
            }
            let m = g.marks.pin[k as usize];
            (m.short, m.space)
        })
    };
    let a = run(&[0, 1, 2, 3]);
    assert_eq!(a, run(&[3, 2, 1, 0]));
    assert_eq!(a, run(&[1, 3, 0, 2]));
    assert_ne!(a.0, EMPTY);
}

#[test]
fn the_metal_of_a_grid_layer_marks_the_pin_nodes_through_the_grid_marks() {
    one_pin(|kit, g, k| {
        g.mark_metal(kit, 0, rect(550, 450, 650, 550), 7);
        assert_eq!(g.marks.pin[k as usize].short, 7);
    });
}

#[test]
fn the_cut_of_an_access_via_marks_the_via_sites_of_the_cut_layer_above_with_a_table() {
    use craft_db::library::{CutClassRef, CutSpacingTable, CutTableEntry, CutTableLayer};
    let all = CutClassRef {
        class: CutClassRef::ALL,
        edge: None,
    };
    let ruled = tech_with(|r| {
        r[3].cut_spacing_tables.push(CutSpacingTable {
            default: None,
            same: None,
            same_mask: false,
            layer: Some(CutTableLayer {
                layer: craft_core::id::LayerId::new(1),
                no_stack: false,
                non_zero_enclosure: false,
                except_enclosure: None,
            }),
            center_to_center: Vec::new(),
            center_and_edge: None,
            prl: None,
            cols: vec![all],
            rows: vec![all],
            entries: vec![CutTableEntry {
                spacing1: Some(200),
                spacing2: Some(200),
            }],
        });
    });
    let i = input();
    // The marks of the `v1` sites one track and two tracks from the `mcon` cut of net 1.
    let marks = |t: &Tech| {
        let kit = kit(t, &i);
        let mut g = graph(&kit);
        let a = g.add_pin(&kit, &i, 1, &term(500, 500)).unwrap();
        g.mark_pin_via(&kit, a, 1);
        [700, 900].map(|x| {
            let n = g.grid_node(&kit, 0, Point { x, y: 500 }).unwrap();
            g.marks.via_space[n as usize]
        })
    };
    assert_eq!(marks(&tech()), [EMPTY, EMPTY]);
    assert_eq!(marks(&ruled), [1, EMPTY]);
}

#[test]
fn the_via_of_a_pin_node_marks_the_other_pin_nodes_and_leaves_its_own_for_its_net() {
    let (t, i) = (tech(), input());
    let kit = kit(&t, &i);
    let mut g = graph(&kit);
    let a = g.add_pin(&kit, &i, 1, &term(500, 500)).unwrap();
    let b = g.add_pin(&kit, &i, 2, &term(500, 500)).unwrap();
    let far = g.add_pin(&kit, &i, 2, &term(1500, 500)).unwrap();
    g.mark_pin_via(&kit, a, 1);
    assert_eq!(g.marks.pin[b as usize].short, 1);
    assert_eq!(g.marks.pin[a as usize].short, 1);
    assert_eq!(g.marks.pin[far as usize].short, EMPTY);
}

#[test]
fn routed_metal_in_the_engine_marks_a_pin_node_on_the_layers_below_the_range_and_a_pin_shape_does_not()
 {
    use sc_drc::{Class, Engine, Owner, Scope, Shape};
    let tech = std::sync::Arc::new(tech());
    let i = input();
    let kit = kit(&tech, &i);
    let marks = |shapes: Vec<Shape>| {
        let mut g = graph(&kit);
        let k = g.add_pin(&kit, &i, 1, &term(500, 500)).unwrap();
        let (engine, _) =
            Engine::build(std::sync::Arc::clone(&tech), shapes, Scope::Routed).unwrap();
        super::super::window::mark_engine(
            &mut g,
            &kit,
            &engine,
            rect(0, 0, 2000, 2000),
            None,
            &crate::detailed::held::Held::default(),
        );
        let m = g.marks.pin[k as usize];
        (m.short, m.space)
    };
    let shape = |layer, owner, r, class| Shape {
        layer,
        owner: Owner::Net(owner),
        rect: r,
        class,
        mask: None,
    };
    // Metal of net 7 on the layer below the range, touching the bottom pad.
    assert_eq!(
        marks(vec![shape(0, 7, rect(550, 450, 650, 550), Class::Routed)]),
        (7, 7)
    );
    // A cut of net 9 on the cut layer below the range, overlapping the mcon cut.
    assert_eq!(
        marks(vec![shape(1, 9, rect(500, 470, 600, 530), Class::Routed)]),
        (9, 9)
    );
    // The pin of another net: a fixed shape, no mark.
    assert_eq!(
        marks(vec![shape(0, 8, rect(550, 450, 650, 550), Class::Fixed)]),
        (EMPTY, EMPTY)
    );
}

#[test]
fn a_pin_node_and_its_marks_take_the_bytes_the_design_page_says() {
    assert_eq!(std::mem::size_of::<super::PinNode>(), 96);
    assert_eq!(std::mem::size_of::<super::PinMark>(), 8);
}

/// The marks of the lookup by bins against a scan over every pin node, with the test of the
/// rectangle written out in full.
fn mark_pins_scan(
    kit: &Kit<'_>,
    nodes: &[super::PinNode],
    marks: &mut [super::PinMark],
    lib: u16,
    rect: Rect,
    owner: u32,
    cut: bool,
) {
    use super::super::graph::add;
    let reach = kit.extent + kit.tech.max_halo();
    for (k, n) in nodes.iter().enumerate() {
        if n.at.x < rect.lo.x - reach || n.at.x > rect.hi.x + reach {
            continue;
        }
        for pad in [n.bottom, n.cut, n.top]
            .into_iter()
            .flatten()
            .filter(|p| p.lib == lib)
        {
            let is_cut = n.cut.is_some_and(|c| c.lib == lib && c.rect == pad.rect);
            if is_cut != cut {
                continue;
            }
            let (pw, rw) = (
                pad.rect.width().min(pad.rect.height()),
                rect.width().min(rect.height()),
            );
            let s = if cut {
                kit.tech.cut_reach(usize::from(lib))
            } else {
                kit.tech.classic_spacing(usize::from(lib), pw, rw, 0, true) as i32
            };
            let p = pad.rect;
            let near = rect.lo.x - s < p.hi.x
                && p.lo.x < rect.hi.x + s
                && rect.lo.y - s < p.hi.y
                && p.lo.y < rect.hi.y + s;
            if !near {
                continue;
            }
            let m = &mut marks[k];
            add(&mut m.space, owner);
            if rect.lo.x <= p.hi.x
                && p.lo.x <= rect.hi.x
                && rect.lo.y <= p.hi.y
                && p.lo.y <= rect.hi.y
            {
                add(&mut m.short, owner);
            }
        }
    }
}

#[test]
#[allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "a small random generator over small ranges"
)]
fn the_marks_of_the_pin_lookup_equal_a_scan_over_every_pin_node() {
    let t = tech();
    let mut i = input();
    i.xs = vec![0, 8000];
    i.ys = vec![0, 8000];
    let tracks: Vec<i32> = (0..40).map(|k| 100 + 200 * k).collect();
    for l in i.layers.iter_mut().chain(i.pin_layers.iter_mut()) {
        l.tracks = tracks.clone();
    }
    let mut kit = kit(&t, &i);
    for l in &mut kit.layers {
        l.tracks = tracks.clone();
    }
    let uses: Vec<LayerUse> = (0..2)
        .map(|_| LayerUse {
            forced: Vec::new(),
            coords: Vec::new(),
        })
        .collect();
    let mut g = WindowGraph::build(&kit, rect(0, 0, 8000, 8000), (0, 0), (1, 1), &uses);
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut rnd = move |n: i32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as i32
    };
    for _ in 0..300 {
        let (x, y) = (100 + 200 * rnd(39), 100 + 200 * rnd(39));
        g.add_pin(&kit, &i, 1 + rnd(5) as u32, &term(x, y));
    }
    assert!(g.pins.nodes.len() > 100);
    let mut want = vec![super::PinMark::EMPTY; g.pins.nodes.len()];
    for _ in 0..3000 {
        let lib = [0u16, 1, 2][rnd(3) as usize];
        let (x, y) = (rnd(8000), rnd(8000));
        let r = rect(
            x,
            y,
            (x + 20 + rnd(1500)).min(8000),
            (y + 20 + rnd(300)).min(8000),
        );
        let owner = 1 + rnd(5) as u32;
        g.mark_pins(&kit, lib, r, owner, lib == 1);
        mark_pins_scan(&kit, &g.pins.nodes, &mut want, lib, r, owner, lib == 1);
    }
    let got: Vec<_> = g.marks.pin.iter().map(|m| (m.short, m.space)).collect();
    let want: Vec<_> = want.iter().map(|m| (m.short, m.space)).collect();
    assert!(want.iter().any(|m| m.1 != EMPTY));
    assert_eq!(got, want);
}

#[test]
fn a_spacing_table_marks_a_pin_node_on_the_axis_it_is_for() {
    use craft_db::library::{
        RoutingSpacingTable, RoutingTableKind, SpanLengthRow, SpanLengthTable,
    };
    // 300 across the wires of `li` and `m1` (below and above the cut), 100 along them.
    let table = RoutingSpacingTable {
        wrong_direction: false,
        same_mask: false,
        except_eol: None,
        kind: RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
            exact_span_lengths: Vec::new(),
            prl: vec![0],
            rows: vec![SpanLengthRow {
                span_length: 0,
                allowance: None,
                exact_self: None,
                eol: None,
                spacing: vec![300],
            }],
        }),
    };
    let t = tech_with(|r| {
        for l in [0, 2] {
            r[l].routing_spacing_tables = vec![table.clone()];
        }
    });
    let i = input();
    let kit = kit(&t, &i);
    // The pads are 450..550 about the point. `li` is vertical, so across it is x; across `m1`
    // is y.
    for (lib, across, along) in [
        (0, rect(849, 450, 949, 550), rect(450, 849, 550, 949)),
        (2, rect(450, 849, 550, 949), rect(849, 450, 949, 550)),
    ] {
        let mut g = graph(&kit);
        let k = g.add_pin(&kit, &i, 1, &term(500, 500)).unwrap() as usize;
        g.mark_pins(&kit, lib, along, 7, false);
        assert_eq!(g.marks.pin[k].space, EMPTY, "lib {lib}");
        g.mark_pins(&kit, lib, across, 7, false);
        assert_eq!(g.marks.pin[k].space, 7, "lib {lib}");
    }
}

#[test]
fn a_spacing_table_leaves_a_pin_node_at_an_exact_gap_unmarked() {
    use craft_db::library::{
        RoutingSpacingTable, RoutingTableKind, SpanAllowance, SpanLengthRow, SpanLengthTable,
    };
    // 300 across the wires of `m1`, or exactly 200.
    let table = RoutingSpacingTable {
        wrong_direction: false,
        same_mask: false,
        except_eol: None,
        kind: RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
            exact_span_lengths: Vec::new(),
            prl: vec![0],
            rows: vec![SpanLengthRow {
                span_length: 0,
                allowance: Some(SpanAllowance::Exact(200)),
                exact_self: None,
                eol: None,
                spacing: vec![300],
            }],
        }),
    };
    let t = tech_with(|r| r[2].routing_spacing_tables = vec![table.clone()]);
    let i = input();
    let kit = kit(&t, &i);
    // The pads are 450..550 about the point; `m1` is horizontal.
    for (gap, marked) in [(199, true), (200, false), (201, true), (300, false)] {
        let mut g = graph(&kit);
        let k = g.add_pin(&kit, &i, 1, &term(500, 500)).unwrap() as usize;
        g.mark_pins(&kit, 2, rect(450, 550 + gap, 550, 650 + gap), 7, false);
        assert_eq!(g.marks.pin[k].space == 7, marked, "gap {gap}");
    }
}
