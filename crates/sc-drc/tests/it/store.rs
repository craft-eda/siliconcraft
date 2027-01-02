//! The shape store and the check by tiles against the check of one engine of every shape.

use std::collections::BTreeMap;

use craft_core::geom::Rect;
use craft_db::library::{CutSpacing, Enclosure, EnclosureSide, Spacing, SpacingRule, SpacingTable};
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Owner, Partition, Rule, Scope, Shape, Store, Violation};

use crate::common::{tech, wire};

pub fn rules() -> sc_drc::Tech {
    tech(5, |r| {
        r[0].spacing_tables.push(SpacingTable::ParallelRunLength {
            lengths: vec![0, 500],
            widths: vec![0, 300],
            spacing: vec![100, 100, 100, 200],
        });
        r[0].area_um2 = Some(0.03);
        r[1].spacing.push(Spacing {
            min: 150,
            rule: SpacingRule::Cut {
                center_to_center: false,
                same_net: false,
                kind: CutSpacing::Plain,
            },
        });
        r[1].enclosure.push(Enclosure {
            side: Some(EnclosureSide::Above),
            overhang1: 0,
            overhang2: 50,
            width: Some(300),
            except_extra_cut: None,
            length: None,
        });
        r[2].spacing.push(Spacing {
            min: 120,
            rule: SpacingRule::Plain,
        });
    })
}

/// A layout from a fixed stream: few nets with long wires on both metals (polygons that cross
/// many windows), cuts (some equal), fixed obstructions and violations of several kinds.
pub fn layout(n: u32) -> Vec<Shape> {
    let mut s = Vec::new();
    let mut x: u64 = 99;
    let mut next = |m: u64| {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i32::try_from((x >> 33) % m).unwrap()
    };
    for i in 0..n {
        let (x0, y0) = (next(220) * 50, next(220) * 50);
        let net = next(5) as u32;
        match i % 5 {
            0 => s.push(wire(0, net, x0, y0, x0 + 100 + next(24) * 50, y0 + 100)),
            1 => s.push(wire(2, net, x0, y0, x0 + 100, y0 + 100 + next(24) * 50)),
            2 => {
                s.push(wire(1, net, x0, y0, x0 + 100, y0 + 100));
                s.push(wire(1, net, x0, y0, x0 + 100, y0 + 100));
                s.push(wire(2, net, x0, y0 - 50, x0 + 100, y0 + 150));
            }
            3 => s.push(Shape {
                layer: 0,
                owner: Owner::Obstruction(next(7) as u32),
                rect: rect(x0, y0, x0 + 100 + next(20) * 50, y0 + 200),
                class: Class::Fixed,
                mask: None,
            }),
            _ => s.push(wire(0, net, x0, y0, x0 + 300, y0 + 300)),
        }
    }
    s
}

/// `got` equals `want`; a difference names its size and the first violations that differ.
pub fn same(got: &[Violation], want: &[Violation], what: &str) {
    if got == want {
        return;
    }
    let missing: Vec<_> = want.iter().filter(|v| !got.contains(v)).take(3).collect();
    let extra: Vec<_> = got.iter().filter(|v| !want.contains(v)).take(3).collect();
    panic!(
        "{what}: {} violations against {}; missing {missing:?}; extra {extra:?}",
        got.len(),
        want.len()
    );
}

pub fn whole(shapes: &[Shape]) -> Vec<Violation> {
    let (e, _) = Engine::build(rules(), shapes.to_vec(), Scope::Routed).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive).unwrap()
}

pub fn tiled(shapes: &[Shape], parts: u64) -> Vec<Violation> {
    let s = Store::build(rules(), shapes.to_vec(), Scope::Routed).unwrap();
    let w = s.windows_of(parts);
    s.check_windows(&w, &Job::default()).unwrap().violations
}

/// The bounding box of each polygon of the store, by least shape.
fn boxes(s: &Store) -> BTreeMap<u32, Rect> {
    let mut m: BTreeMap<u32, Rect> = BTreeMap::new();
    for (i, sh) in s.shapes().iter().enumerate() {
        let p = s.polygon_of()[i];
        m.entry(p)
            .and_modify(|b| *b = b.union(&sh.rect))
            .or_insert(sh.rect);
    }
    m
}

#[test]
fn the_tiled_check_equals_the_check_of_one_engine_at_any_thread_count() {
    let shapes = layout(6000);
    let want = whole(&shapes);
    assert!(want.len() > 200, "{}", want.len());
    let got = craft_kernel::determinism_check(|| tiled(&shapes, 256));
    same(&got, &want, "256 windows");
    for parts in [1, 8, 64] {
        same(&tiled(&shapes, parts), &want, &format!("parts {parts}"));
    }
}

#[test]
fn the_polygons_of_the_store_are_those_of_the_engine() {
    let shapes = layout(4000);
    let (e, _) = Engine::build(rules(), shapes.clone(), Scope::Routed).unwrap();
    let s = craft_kernel::determinism_check(|| {
        Store::build(rules(), shapes.clone(), Scope::Routed)
            .unwrap()
            .polygon_of()
            .to_vec()
    });
    let store = Store::build(rules(), shapes.clone(), Scope::Routed).unwrap();
    assert_eq!(store.polygons(), e.polys.len() as u64);
    let mut long = 0;
    for p in &e.polys {
        let least = *p.shapes.iter().min().unwrap();
        long += usize::from(p.shapes.len() > 3);
        for &i in &p.shapes {
            assert_eq!(s[i as usize], least);
        }
    }
    assert!(long > 20, "{long}");
}

#[test]
fn a_violation_on_a_window_edge_counts_once() {
    // The lists are compared after `sort`, the order of `Violation` (the canonical order), and
    // the merge of `check_windows` is left out on purpose, so a repeat would show.
    let shapes = layout(6000);
    let want = whole(&shapes);
    let s = Store::build(rules(), shapes, Scope::Routed).unwrap();
    let windows = s.windows_of(256);
    assert!(windows.len() > 8, "{}", windows.len());
    // The lists of the windows without the merge: no repeat, and together the whole list.
    let mut all: Vec<Violation> = Vec::new();
    for w in &windows {
        all.extend(s.check_window(*w).unwrap().violations);
    }
    all.sort();
    same(&all, &want, "the windows one by one");
    // Some violations start on an edge of a window, and some polygons cross one, so the
    // layout does exercise the edges.
    let on_edge = |r: Rect, w: &Rect| r.lo.x == w.lo.x || r.lo.y == w.lo.y;
    let n = want
        .iter()
        .filter(|v| windows.iter().any(|w| on_edge(v.rect, w)))
        .count();
    assert!(n > 0);
    let across = boxes(&s)
        .values()
        .filter(|b| {
            windows
                .iter()
                .any(|w| b.lo.x < w.lo.x && w.lo.x < b.hi.x && b.lo.y < w.hi.y && w.lo.y < b.hi.y)
        })
        .count();
    assert!(across > 20, "{across}");
}

#[test]
fn a_polygon_across_windows_keeps_its_area_and_its_shape_rules() {
    // One long net of pieces that are small alone and large as a polygon, and filler so that
    // the layout is cut into windows along it.
    let mut shapes: Vec<Shape> = (0..600)
        .map(|i| wire(0, 1, i * 100, 6100, i * 100 + 150, 6200))
        .collect();
    shapes.extend(layout(8000));
    same(&tiled(&shapes, 256), &whole(&shapes), "a long polygon");
}

#[test]
fn a_halo_shorter_than_the_reach_is_made_up_by_the_extension() {
    // Long parallel wires of one net with other nets between and beside them: the markers
    // are longer than any halo, and the polygons beside the run decide the result.
    let mut shapes = layout(3000);
    for k in 0..40 {
        let y = 500 + k * 220;
        shapes.push(wire(0, 100 + k as u32 % 3, 0, y, 9000, y + 100));
        shapes.push(wire(
            0,
            100 + (k as u32 + 1) % 3,
            4000 + k * 50,
            y + 60,
            4300 + k * 50,
            y + 160,
        ));
    }
    let want = whole(&shapes);
    let s = Store::build(rules(), shapes, Scope::Routed).unwrap();
    let windows = s.windows_of(64);
    let mut got: Vec<Violation> = Vec::new();
    let mut extended = 0;
    for w in &windows {
        let c = s.check_window_with(*w, 0).unwrap();
        extended += u32::from(c.rounds > 1);
        got.extend(c.violations);
    }
    got.sort();
    got.dedup();
    assert!(extended > 0, "no window was extended");
    same(&got, &want, "halo 0");
}

/// `layout` and rings: four wires of one net that close a hole, and a stub inside some.
fn with_rings(n: u32) -> Vec<Shape> {
    let mut shapes = layout(n);
    for k in 0..30 {
        let (x, y) = (500 + k * 300, 400 + (k % 7) * 1000);
        let net = 50 + k as u32;
        shapes.push(wire(0, net, x, y, x + 1000, y + 100));
        shapes.push(wire(0, net, x, y + 700, x + 1000, y + 800));
        shapes.push(wire(0, net, x, y, x + 100, y + 800));
        shapes.push(wire(0, net, x + 900, y, x + 1000, y + 800));
        if k % 2 == 0 {
            shapes.push(wire(0, net, x + 400, y + 100, x + 500, y + 300));
        }
    }
    shapes
}

#[test]
fn the_anchor_of_a_polygon_is_the_least_lower_left_corner_of_its_shapes() {
    let shapes = with_rings(4000);
    let (e, _) = Engine::build(rules(), shapes.clone(), Scope::Routed).unwrap();
    let mut want: Vec<(i32, i32)> = e
        .polys
        .iter()
        .filter(|p| p.alive)
        .map(|p| (p.anchor.x, p.anchor.y))
        .collect();
    let s = Store::build(rules(), shapes, Scope::Routed).unwrap();
    let got = std::sync::Mutex::new(Vec::new());
    s.visit_anchors(|p| got.lock().unwrap().push((p.x, p.y)))
        .unwrap();
    let mut got = got.into_inner().unwrap();
    got.sort_unstable();
    want.sort_unstable();
    assert_eq!(got.len() as u64, s.polygons());
    assert_eq!(got, want);
}

/// What `mark_engine` reads of an engine: the pieces meeting `q` per layer with their owners.
pub fn pieces(e: &Engine, q: Rect) -> Vec<(u16, Owner, Rect, bool)> {
    let mut v = Vec::new();
    for l in 0..e.tech.layers.len() {
        for (p, _, piece) in e.maxrects(l as u16, q) {
            v.push((l as u16, e.polys[p as usize].owner, piece.rect, piece.fixed));
        }
    }
    v.sort_unstable();
    v
}

#[test]
fn a_local_engine_gives_the_pieces_of_the_engine_of_every_shape() {
    let shapes = with_rings(4000);
    let (whole, _) = Engine::build(rules(), shapes.clone(), Scope::Routed).unwrap();
    let s = Store::build(rules(), shapes, Scope::Routed).unwrap();
    let mut seen = 0;
    for k in 0..60 {
        let (x, y) = (k * 170 % 11000, k * 410 % 11000);
        let q = rect(x, y, x + 600 + k * 40, y + 500 + k * 30);
        let want = pieces(&whole, q);
        seen += want.len();
        let local = s.local_engine(q).unwrap();
        assert_eq!(pieces(&local, q), want, "{q:?}");
        assert!(local.escaped().is_empty(), "{q:?}");
    }
    assert!(seen > 200, "{seen}");
}

#[test]
fn a_local_engine_without_a_shape_does_not_see_it_and_sees_every_other() {
    // Two shapes of different owners 50 apart on layer 0 (spacing 100): the engine of both
    // holds the violation; the engine without the second shape (the one whole `Shape` value in
    // the sorted skip list: layer, owner, rectangle and class all count) holds none. A shape that
    // differs in any field, such as the same rectangle of another owner, stays.
    let a = Shape {
        layer: 0,
        owner: Owner::Net(1),
        rect: rect(0, 0, 400, 100),
        class: Class::Routed,
        mask: None,
    };
    let b = Shape {
        layer: 0,
        owner: Owner::Net(2),
        rect: rect(450, 0, 850, 100),
        class: Class::Routed,
        mask: None,
    };
    let s = Store::build(rules(), vec![a, b], Scope::Routed).unwrap();
    let q = rect(-500, -500, 1500, 500);
    let both = s.local_engine(q).unwrap();
    assert_ne!(both.check_region(q).len(), 0);
    let none: &[Shape] = &[];
    let held = s.local_engine_without(q, none).unwrap();
    assert_ne!(held.check_region(q).len(), 0);
    let without = s.local_engine_without(q, &[b]).unwrap();
    assert_eq!(without.check_region(q).len(), 0);
    // The same rectangle with another owner is another shape: not skipped.
    let other = Shape {
        owner: Owner::Net(3),
        ..b
    };
    let held = s.local_engine_without(q, &[other]).unwrap();
    assert_ne!(held.check_region(q).len(), 0);
}

#[test]
fn the_short_only_check_is_the_shorts_of_the_full_check() {
    let shapes = layout(6000);
    let want: Vec<Violation> = tiled(&shapes, 64)
        .into_iter()
        .filter(|v| v.rule == Rule::Short)
        .collect();
    assert!(want.len() > 20, "{}", want.len());
    let got = craft_kernel::determinism_check(|| {
        sc_drc::check_tiled_shorts(rules(), shapes.clone(), Scope::Routed, &Job::default())
            .unwrap()
            .violations
    });
    same(&got, &want, "shorts only");
}

#[test]
fn windows_over_a_region_tile_it_and_find_a_short_outside_the_shapes() {
    let fixed = wire(0, 1, 5000, 5000, 6000, 5100);
    let s = Store::build(rules(), vec![fixed], Scope::Routed).unwrap();
    let die = rect(0, 0, 8000, 8000);
    let w = s.windows_over(die, 8);
    for p in [(10, 10), (7990, 7990), (10, 7990), (7990, 10)] {
        assert!(
            w.iter()
                .any(|r| r.lo.x <= p.0 && p.0 < r.hi.x && r.lo.y <= p.1 && p.1 < r.hi.y),
            "{p:?} lies in no window of {w:?}"
        );
    }
    let two = vec![
        fixed,
        wire(0, 2, 100, 100, 300, 200),
        wire(0, 3, 200, 100, 400, 200),
    ];
    let s = Store::build(rules(), two, Scope::Routed).unwrap();
    let shorts = |w: &[Rect]| {
        s.check_windows(w, &Job::default())
            .unwrap()
            .violations
            .into_iter()
            .filter(|v| v.rule == Rule::Short)
            .count()
    };
    assert_eq!(shorts(&s.windows_over(die, 8)), 1);
    assert_eq!(shorts(&s.windows_of(8)), 1);
}

/// Long wires of different nets across many tiles, with a corner spacing rule: the far corner
/// of an edge is no work for a tile it is not near.
#[test]
fn a_corner_far_from_a_tile_costs_the_tile_no_second_round_of_shapes() {
    use craft_db::library::{CornerKind, CornerSpacing, CornerSpacingRow};
    let t = tech(0, |r| {
        r[0].corner_spacing.push(CornerSpacing {
            corner: CornerKind::Convex {
                same_mask: false,
                only: None,
                except_eol: None,
            },
            except_same: None,
            rows: vec![CornerSpacingRow {
                width: 0,
                spacing: 30,
                spacing2: None,
            }],
        });
    });
    // 40 wires of 100 000 across 20 tiles of 5000; the corners are at the ends.
    let mut shapes: Vec<Shape> = (0..40_i32)
        .map(|k| wire(0, k.unsigned_abs(), 0, k * 400, 100_000, k * 400 + 100))
        .collect();
    // Metal of other nets lies beside each far corner, so a query there finds shapes to gather.
    shapes.extend((0..40_i32).map(|k| {
        wire(
            0,
            100 + k.unsigned_abs(),
            100_020,
            k * 400,
            100_120,
            k * 400 + 100,
        )
    }));
    let s = Store::build(t, shapes, Scope::Routed).unwrap();
    let mut rounds = 0;
    let mut built = 0;
    for k in 2..18 {
        let w = rect(k * 5000, 0, (k + 1) * 5000, 16_000);
        let c = s.check_window(w).unwrap();
        assert_eq!(c.violations, []);
        rounds += u64::from(c.rounds - 1);
        built += c.built;
    }
    // The gathering of a tile holds the wires across it, once: no tile reaches for an end.
    assert_eq!(rounds, 0, "second rounds");
    assert!(built <= 16 * 40 * 2, "shapes built: {built}");
}
