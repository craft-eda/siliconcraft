//! The marks on a layer with masks: a line and metal of one mask keep what a `SAMEMASK` table
//! asks, a line of another mask only the plain spacing.

use std::num::NonZeroU8;

use craft_core::geom::{Point, Rect};
use craft_core::mask::Mask;
use craft_db::library::{
    Direction, Layer, LayerKind, LayerRules, RoutingSpacingTable, RoutingTableKind, Spacing,
    SpacingRule,
};
use sc_drc::{Class, Engine, Owner, Scope, Shape, Tech};

use super::{Kit, LayerInfo, LayerUse, PairVia, WindowGraph, WwMarks};
use crate::detailed::held::Held;
use crate::detailed::window::mark_engine;
use crate::masks::{LayerMasks, WireMasks};

fn m(n: u8) -> Mask {
    NonZeroU8::new(n)
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect {
        lo: Point { x: x0, y: y0 },
        hi: Point { x: x1, y: y1 },
    }
}

/// The technology: `m1` (horizontal) and `m2` with two masks, plain spacing 100 and 300 between
/// shapes of one mask.
fn tech() -> Tech {
    let layer = |name: &str, kind, direction, masks| Layer {
        masks,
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
    let two = Some(2);
    let layers = vec![
        layer("m1", LayerKind::Routing, Some(Direction::Horizontal), two),
        layer("v1", LayerKind::Cut, None, None),
        layer("m2", LayerKind::Routing, Some(Direction::Vertical), two),
    ];
    let mut rules = vec![LayerRules::default(); 3];
    for r in [0, 2] {
        rules[r].spacing.push(Spacing {
            min: 100,
            rule: SpacingRule::Plain,
        });
        rules[r].routing_spacing_tables = vec![RoutingSpacingTable {
            wrong_direction: false,
            same_mask: true,
            except_eol: None,
            kind: RoutingTableKind::ParallelRunLength {
                lengths: vec![0],
                widths: vec![0],
                spacing: vec![300],
                except_within: vec![None],
            },
        }];
    }
    Tech::new(&layers, &rules, 1000, 1).0
}

/// A window of 2000 by 2000 with tracks every 200 from 100 whose masks alternate from 1: the
/// line at 500 has mask 1, that at 700 mask 2.
fn with_graph<T>(f: impl FnOnce(&Kit<'_>, WindowGraph) -> T) -> T {
    let t = tech();
    let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
    let masked: Vec<(i32, Mask)> = tracks
        .iter()
        .map(|&y| (y, m(if (y - 100) % 400 == 0 { 1 } else { 2 })))
        .collect();
    let masks = WireMasks::new(
        [(0, true), (2, false)]
            .map(|(lib, h)| LayerMasks::new(lib, h, masked.clone(), Vec::new(), Vec::new()))
            .to_vec(),
    );
    let info = |lib, horizontal, wrong_way| LayerInfo {
        lib,
        horizontal,
        width: 100,
        tracks: tracks.clone(),
        layer_pitch: 200,
        wrong_way,
    };
    let pad = rect(-50, -50, 50, 50);
    let xs: Vec<i32> = vec![0, 2000];
    let kit = Kit {
        layers: vec![info(0, true, true), info(2, false, false)],
        pairs: vec![PairVia {
            via: 0,
            cut_lib: 1,
            bottom: pad,
            cut: rect(-30, -30, 30, 30),
            top: pad,
        }],
        xs: &xs,
        ys: &xs,
        pitch: 200,
        tech: &t,
        extent: 0,
        masks: &masks,
    };
    let uses = vec![LayerUse::default(); 2];
    let mut g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
    g.finish(&kit);
    f(&kit, g)
}

fn node(g: &WindowGraph, y: i32, x: i32) -> usize {
    let gr = &g.grids[0];
    let i = gr.lines.binary_search(&y).unwrap();
    let c = gr.coords.binary_search(&x).unwrap();
    gr.base as usize + i * gr.coords.len() + c
}

fn ww(g: &WindowGraph, marks: impl Fn(&WwMarks) -> &Vec<u32>, y: i32, x: i32) -> u32 {
    let gr = &g.grids[0];
    let i = gr.lines.binary_search(&y).unwrap();
    let c = gr.coords.binary_search(&x).unwrap();
    let k = gr.ww_at[c] as usize;
    marks(&g.marks.ww[0])[i * gr.ww.len() + k]
}

/// Metal from y = 950 to 1050: 200 above the wire of the line 700 (mask 2), and 200 above the
/// wrong-way step from 500 to 700, which takes mask 1.
const METAL: Rect = Rect {
    lo: Point { x: 850, y: 950 },
    hi: Point { x: 1000, y: 1050 },
};

#[test]
fn a_line_of_the_mask_of_the_metal_keeps_the_same_mask_spacing_and_the_other_does_not() {
    for (mask, marked) in [(m(2), true), (m(1), false), (None, false)] {
        with_graph(|kit, mut g| {
            g.mark_metal_of(kit, 0, METAL, mask, 5);
            let wire = g.marks.wire_space[node(&g, 700, 900)] == 5;
            let via = g.marks.via_space[node(&g, 700, 900)] == 5;
            assert_eq!((wire, via), (marked, marked), "metal of mask {mask:?}");
        });
    }
}

#[test]
fn a_wrong_way_step_takes_the_mask_of_its_lower_line() {
    for (mask, marked) in [(m(1), true), (m(2), false)] {
        with_graph(|kit, mut g| {
            g.mark_metal_of(kit, 0, METAL, mask, 5);
            let step = ww(&g, |m| &m.space, 500, 900) == 5;
            assert_eq!(step, marked, "metal of mask {mask:?}");
        });
    }
}

/// A pin of another net: the line of its mask stays away from it, the line of the other mask
/// passes at the plain spacing. The pin reaches the marks through the shapes of the engine.
#[test]
fn a_line_of_the_mask_of_a_pin_keeps_away_from_it() {
    for (mask, marked) in [(m(2), true), (m(1), false)] {
        with_graph(|kit, mut g| {
            let pin = Shape {
                layer: 0,
                owner: Owner::Net(9),
                rect: METAL,
                class: Class::Fixed,
                mask,
            };
            let (engine, _) = Engine::build(kit.tech.clone(), vec![pin], Scope::Routed).unwrap();
            mark_engine(
                &mut g,
                kit,
                &engine,
                rect(0, 0, 2000, 2000),
                None,
                &Held::default(),
            );
            let wire = g.marks.wire_space[node(&g, 700, 900)];
            assert_eq!(wire != super::EMPTY, marked, "pin of mask {mask:?}");
        });
    }
}
