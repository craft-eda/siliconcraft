//! The region index: queries against a brute-force scan, the size of the keys and the thread
//! count.

use craft_core::geom::{Point, Rect};
use sc_drc::index::{Bins, Index, Item, ItemKind, meets};
use sc_drc::shape::rect;

/// Items from a fixed stream: small rectangles, long wires and a few big ones on four layers.
fn items(n: u32) -> Vec<Item> {
    let mut x: u64 = 11;
    let mut next = |m: u64| {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i32::try_from((x >> 33) % m).unwrap()
    };
    (0..n)
        .map(|i| {
            let (x0, y0) = (next(5000), next(5000));
            let (w, h) = match i % 7 {
                0 => (next(3000), 10),
                1 => (10, next(3000)),
                2 if i % 211 == 2 => (next(5000), next(5000)),
                _ => (next(60), next(60)),
            };
            Item {
                layer: (next(4)) as u16,
                rect: rect(x0, y0, x0 + w, y0 + h),
                kind: ItemKind::Shape(i),
            }
        })
        .collect()
}

fn brute(all: &[Item], layer: u16, q: Rect) -> Vec<Item> {
    all.iter()
        .copied()
        .filter(|it| it.layer == layer && meets(it.rect, q))
        .collect()
}

fn queries() -> Vec<(u16, Rect)> {
    let mut x: u64 = 5;
    let mut next = |m: u64| {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i32::try_from((x >> 33) % m).unwrap()
    };
    let mut v = vec![(0, rect(-100, -100, 6000, 6000)), (9, rect(0, 0, 50, 50))];
    for _ in 0..300 {
        let (x0, y0) = (next(5200) - 100, next(5200) - 100);
        v.push((next(4) as u16, rect(x0, y0, x0 + next(800), y0 + next(800))));
    }
    v
}

fn area() -> Rect {
    rect(0, 0, 5000, 5000)
}

#[test]
fn a_query_returns_the_items_that_meet_in_item_order() {
    let all = items(20_000);
    let ix = Index::build(all.clone(), area(), &[1, 40, 1, 100]).unwrap();
    for (l, q) in queries() {
        assert_eq!(ix.query(l, q), brute(&all, l, q), "layer {l} {q:?}");
    }
}

#[test]
fn added_items_follow_the_built_ones() {
    let all = items(3000);
    let mut ix = Index::build(all.clone(), area(), &[1, 1, 1, 1]).unwrap();
    let mut grown = all;
    for (i, it) in items(200).into_iter().enumerate() {
        let it = Item {
            kind: ItemKind::Shape(10_000 + i as u32),
            ..it
        };
        ix.add(it);
        grown.push(it);
    }
    for (l, q) in queries() {
        let mut want = brute(&grown[..3000], l, q);
        want.extend(brute(&grown[3000..], l, q));
        assert_eq!(ix.query(l, q), want, "layer {l} {q:?}");
    }
}

#[test]
fn an_empty_index_and_a_layer_without_items_answer_nothing() {
    let ix = Index::build(Vec::new(), area(), &[1, 1]).unwrap();
    assert_eq!(ix.query(0, area()), Vec::<Item>::new());
    let one = Item {
        layer: 2,
        rect: rect(5, 5, 9, 9),
        kind: ItemKind::Shape(0),
    };
    let ix = Index::build(vec![one], area(), &[1]).unwrap();
    assert_eq!(ix.query(2, area()), vec![one]);
    assert_eq!(ix.query(1, area()), Vec::<Item>::new());
    assert_eq!(ix.query(7, area()), Vec::<Item>::new());
}

#[test]
fn an_inverted_rectangle_answers_nothing() {
    let all = items(20_000);
    let mut ix = Index::build(all.clone(), area(), &[1, 1, 1, 1]).unwrap();
    // One item in the grid and one on a layer without a grid, both added after the build.
    for layer in [0, 9] {
        ix.add(Item {
            layer,
            rect: area(),
            kind: ItemKind::Shape(20_000),
        });
    }
    let bins = Bins::build(
        all.len(),
        |i| (all[i].layer, all[i].rect),
        area(),
        &[1, 1, 1, 1],
    )
    .unwrap();
    let inverted = |x0, y0, x1, y1| Rect {
        lo: Point { x: x0, y: y0 },
        hi: Point { x: x1, y: y1 },
    };
    // Inverted in x, in y and in both, far apart and by one unit (inside one bin).
    for q in [
        inverted(4000, 1000, 1000, 4000),
        inverted(1000, 4000, 4000, 1000),
        inverted(4000, 4000, 1000, 1000),
        inverted(2501, 1000, 2500, 4000),
        inverted(1000, 2501, 4000, 2500),
    ] {
        for layer in [0, 1, 2, 3, 9] {
            assert_eq!(
                ix.query(layer, q),
                Vec::<Item>::new(),
                "layer {layer} {q:?}"
            );
            assert_eq!(
                bins.candidates(layer, q),
                Vec::<u32>::new(),
                "layer {layer} {q:?}"
            );
        }
    }
}

#[test]
fn a_key_takes_four_bytes() {
    let ix = Index::build(items(20_000), area(), &[1, 1, 1, 1]).unwrap();
    assert!(ix.entries() > 20_000, "{}", ix.entries());
    assert_eq!(ix.key_bytes(), 4 * ix.entries());
}

#[test]
fn the_index_is_the_same_at_any_thread_count() {
    let all = items(20_000);
    let qs = queries();
    let got = craft_kernel::determinism_check(|| {
        let ix = Index::build(all.clone(), area(), &[1, 40, 1, 100]).unwrap();
        (
            ix.entries(),
            qs.iter().map(|&(l, q)| ix.query(l, q)).collect::<Vec<_>>(),
        )
    });
    assert!(got.0 > 20_000);
}

/// The bins against a serial fill in entry order. The build has more bins than one block of the
/// prefix sum holds (65536), so the sums of the blocks before are in the ends.
#[test]
fn the_bins_hold_their_entries_ascending_at_any_thread_count() {
    let side = 1 << 20;
    let place = |i: usize| {
        let x = i32::try_from(i.wrapping_mul(7919) % (side - 8)).unwrap();
        let y = i32::try_from(i.wrapping_mul(104_729) % (side - 8)).unwrap();
        (0, rect(x, y, x + 8, y + 8))
    };
    let n = 600_000;
    let side = i32::try_from(side).unwrap();
    let got = craft_kernel::determinism_check(|| {
        let bins = Bins::build(n, place, rect(0, 0, side, side), &[1]).unwrap();
        assert!(bins.bins() > 1 << 16, "{}", bins.bins());
        let mut want = vec![Vec::new(); bins.bins()];
        for i in 0..n {
            let (layer, r) = place(i);
            for b in bins.bins_of(layer, r) {
                want[b].push(u32::try_from(i).unwrap());
            }
        }
        for (b, w) in want.iter().enumerate() {
            assert_eq!(bins.bin(b), w, "bin {b}");
        }
        bins.entries()
    });
    assert!(got >= n);
}

/// Built items, then added ones (one on a layer without a grid), in a fixed order.
fn grown_index(n: u32) -> (Index, Vec<Item>) {
    let all = items(n);
    let mut ix = Index::build(all.clone(), area(), &[1, 1, 1, 1]).unwrap();
    let mut added = Vec::new();
    for (i, it) in items(300).into_iter().enumerate() {
        let layer = if i % 50 == 0 { 9 } else { it.layer };
        let it = Item {
            layer,
            kind: ItemKind::Shape(100_000 + i as u32),
            ..it
        };
        ix.add(it);
        added.push(it);
    }
    (ix, added)
}

#[test]
fn a_visit_with_a_reused_scratch_equals_the_brute_scan_across_indexes() {
    use std::ops::ControlFlow;
    let mut scratch = sc_drc::index::Scratch::new();
    // Large, small, large again: the scratch carries nothing from one index to the next.
    for n in [6000, 700, 9000] {
        let (ix, added) = grown_index(n);
        let all = items(n);
        for (l, q) in queries().into_iter().chain([(9, area())]) {
            let mut want = brute(&all, l, q);
            want.extend(brute(&added, l, q));
            let mut got = Vec::new();
            ix.visit_with(&mut scratch, l, q, |it| {
                got.push(*it);
                ControlFlow::Continue(())
            });
            assert_eq!(got, want, "n {n} layer {l} {q:?}");
            assert_eq!(ix.query(l, q), want, "n {n} layer {l} {q:?}");
        }
    }
}

#[test]
fn a_visitor_that_breaks_stops_the_query_and_a_nested_query_is_exact() {
    use std::ops::ControlFlow;
    let (ix, added) = grown_index(4000);
    let all = items(4000);
    let q = rect(0, 0, 5000, 5000);
    let want: Vec<Item> = brute(&all, 1, q)
        .into_iter()
        .chain(brute(&added, 1, q))
        .collect();
    let mut seen = 0;
    ix.visit(1, q, |_| {
        seen += 1;
        if seen == 3 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    assert_eq!(seen, 3);
    let mut first = Vec::new();
    ix.visit(1, q, |it| {
        if first.is_empty() {
            assert_eq!(ix.query(2, rect(0, 0, 900, 900)), {
                let mut w = brute(&all, 2, rect(0, 0, 900, 900));
                w.extend(brute(&added, 2, rect(0, 0, 900, 900)));
                w
            });
        }
        first.push(*it);
        ControlFlow::Continue(())
    });
    assert_eq!(first, want);
}
