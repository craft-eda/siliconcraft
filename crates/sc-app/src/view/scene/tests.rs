use super::*;
use sc_view::ObjectKind;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one witness compares exact source bounds and clipped tile output"
)]
fn source_bounds_crossing_tiles_preserve_full_geometry() {
    use super::output::{Selection, select};
    use sc_view::request::TileBounds;
    let limits = Limits::default();
    let config = super::super::ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: std::time::Duration::from_millis(1),
    };
    let (catalog, _publisher) = ViewCatalog::new(
        &limits,
        config,
        std::sync::Arc::new(super::super::SystemClock::default()),
    )
    .unwrap();
    let budget = catalog.budget();
    let key = ViewKey {
        session: sc_view::SessionId([31; 16]),
        design: 1,
        generation: 0,
        epoch: 1,
        revision: 0,
    };
    let mut tree = RTree::<Leaf, Parameters>::new_with_params();
    let original = Leaf {
        layer: LayerKind::Blockages,
        object: Some(ObjectId {
            kind: ObjectKind::Blockage,
            raw: 7,
        }),
        coordinates: [4, 1, 16, 9],
        shape: 0,
        technology: None,
        via_cut: None,
    };
    tree.insert(original);
    let label = Leaf {
        layer: LayerKind::Labels,
        object: original.object,
        coordinates: original.coordinates,
        shape: 0,
        technology: None,
        via_cut: None,
    };
    tree.insert(label);
    let negative = Leaf {
        coordinates: [-16, -9, -4, -1],
        ..original
    };
    tree.insert(negative);
    let index = SceneIndex {
        tree: GeometryTree::Shapes(tree),
        key,
        availability: geometry::Availability::default(),
        budget: budget.clone(),
        _credit: budget.reserve(0).unwrap(),
    };
    for (lo, hi) in [(0, 10), (10, 20)] {
        let mut q = TileQuery {
            min_area: 0,
            lease: sc_view::LeaseId(1),
            key,
            rect: Rect::new(
                sc_core::geom::Point { x: lo, y: 0 },
                sc_core::geom::Point { x: hi, y: 10 },
            ),
            lod: 3,
            bounds: TileBounds::Source,
            layers: vec![LayerKind::Blockages, LayerKind::Labels],
            max_records: 7,
        };
        let mut selected = Selection {
            heap: std::collections::BinaryHeap::new(),
            cap: 7,
            truncated: false,
        };
        select(
            &index,
            &sc_db::Design::new(),
            &q,
            &Job::new(None),
            &mut selected,
        )
        .unwrap();
        assert_eq!(selected.heap.into_sorted_vec(), vec![original, label]);
        assert!(!selected.truncated);
        let source_id = output::tile_id(&q);
        q.min_area = 4;
        assert_ne!(
            source_id,
            output::tile_id(&q),
            "detail precision is tile identity"
        );
        q.min_area = 0;
        q.bounds = TileBounds::Clipped;
        assert_ne!(source_id, output::tile_id(&q));
        let mut selected = Selection {
            heap: std::collections::BinaryHeap::new(),
            cap: 7,
            truncated: false,
        };
        select(
            &index,
            &sc_db::Design::new(),
            &q,
            &Job::new(None),
            &mut selected,
        )
        .unwrap();
        let mut clipped = original;
        clipped.coordinates = [4.max(lo), 1, 16.min(hi), 9];
        let mut clipped_label = label;
        clipped_label.coordinates = clipped.coordinates;
        assert_eq!(
            selected.heap.into_sorted_vec(),
            vec![clipped, clipped_label]
        );
        q.bounds = TileBounds::Source;
        q.lod = 0;
        let mut selected = Selection {
            heap: std::collections::BinaryHeap::new(),
            cap: 7,
            truncated: false,
        };
        select(
            &index,
            &sc_db::Design::new(),
            &q,
            &Job::new(None),
            &mut selected,
        )
        .unwrap();
        let aggregates = selected.heap.into_sorted_vec();
        assert_eq!(aggregates.len(), 1);
        assert_eq!(aggregates[0].coordinates, clipped.coordinates);
        assert_eq!(aggregates[0].object, None);
    }
    let q = TileQuery {
        min_area: 0,
        lease: sc_view::LeaseId(1),
        key,
        rect: Rect::new(
            sc_core::geom::Point { x: -10, y: -10 },
            sc_core::geom::Point { x: 0, y: 0 },
        ),
        lod: 3,
        bounds: TileBounds::Source,
        layers: vec![LayerKind::Blockages],
        max_records: 7,
    };
    let mut selected = Selection {
        heap: std::collections::BinaryHeap::new(),
        cap: 7,
        truncated: false,
    };
    select(
        &index,
        &sc_db::Design::new(),
        &q,
        &Job::new(None),
        &mut selected,
    )
    .unwrap();
    assert_eq!(selected.heap.into_sorted_vec(), vec![negative]);
}

#[allow(clippy::unwrap_used, reason = "fixture IDs are at most 1024")]
fn leaf(raw: u32, pattern: u32) -> Leaf {
    let x = match pattern {
        0 => i32::try_from(raw).unwrap(),
        1 => 2048 - i32::try_from(raw).unwrap(),
        2 => i32::try_from((raw * 7919) % 2048).unwrap(),
        _ => 0,
    };
    Leaf {
        layer: LayerKind::Blockages,
        object: Some(ObjectId {
            kind: ObjectKind::Blockage,
            raw,
        }),
        coordinates: [x, x, x + 3, x + 5],
        shape: 0,
        technology: None,
        via_cut: None,
    }
}

#[test]
fn source_audited_layouts_and_heap_peaks_cover_split_patterns() {
    assert_eq!(size_of::<RTreeNode<Leaf>>(), 96);
    assert_eq!(size_of::<RTreeNode<Owner>>(), 96);
    assert_eq!(size_of::<InsertionActionLayout>(), 112);
    for count in [0, 1, 2, 5, 16, 127, 1024] {
        for pattern in 0..4 {
            let ((), measurement) = sc_alloc_probe::measure_peak(|| {
                let mut tree = RTree::<Leaf, Parameters>::new_with_params();
                for raw in 0..count {
                    tree.insert(leaf(raw, pattern));
                }
                std::hint::black_box(&tree);
            });
            assert!(
                measurement.valid,
                "count={count}, pattern={pattern}, {measurement:?}"
            );
            let (retained, scratch) = tree_bytes(count as usize).unwrap();
            assert!(
                measurement.peak_bytes <= retained + scratch,
                "count={count}, pattern={pattern}, {measurement:?}, admitted={}",
                retained + scratch
            );
        }
    }
}

#[test]
fn tree_admission_includes_capacity_slack_and_both_scratch_allocations() {
    // Pinned source obligations: root capacity 5; siblings can grow 2 -> 4 -> 8;
    // realloc can overlap capacity 4; insertion action Vec grows to capacity 4.
    let node = size_of::<RTreeNode<Leaf>>();
    let action = size_of::<InsertionActionLayout>();
    for count in [0, 1, 2, 5, 127] {
        let (retained, scratch) = tree_bytes(count).unwrap();
        assert!(retained >= 8 * count.saturating_sub(1).max(1) * node);
        assert!(scratch >= 4 * node + 4 * action);
    }
    assert_eq!(
        insertion_visits(usize::MAX),
        u64::from(usize::BITS - 1) * 7 + 3
    );
    assert!(insertion_visits(usize::MAX) <= 451);
}

#[test]
fn bounded_selection_is_independent_of_index_insertion_order() {
    use super::output::{Selection, select};
    let mut first = RTree::<Leaf, Parameters>::new_with_params();
    let mut second = RTree::<Leaf, Parameters>::new_with_params();
    for raw in 0..128 {
        first.insert(leaf(raw, 2));
    }
    for raw in (0..128).rev() {
        second.insert(leaf(raw, 2));
    }
    let limits = Limits::default();
    let config = super::super::ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: std::time::Duration::from_millis(1),
    };
    let (catalog, _publisher) = ViewCatalog::new(
        &limits,
        config,
        std::sync::Arc::new(super::super::SystemClock::default()),
    )
    .unwrap();
    let budget = catalog.budget();
    let key = ViewKey {
        session: sc_view::SessionId([31; 16]),
        design: 1,
        generation: 0,
        epoch: 1,
        revision: 0,
    };
    let q = TileQuery {
        min_area: 0,
        bounds: sc_view::request::TileBounds::Clipped,
        lease: sc_view::LeaseId(1),
        key,
        rect: Rect::new(
            sc_core::geom::Point { x: 0, y: 0 },
            sc_core::geom::Point { x: 4096, y: 4096 },
        ),
        lod: 3,
        layers: vec![LayerKind::Blockages],
        max_records: 7,
    };
    let mut result = Vec::new();
    for tree in [first, second] {
        let index = SceneIndex {
            tree: GeometryTree::Shapes(tree),
            key,
            availability: geometry::Availability::default(),
            budget: budget.clone(),
            _credit: budget.reserve(0).unwrap(),
        };
        let mut selected = Selection {
            heap: std::collections::BinaryHeap::with_capacity(7),
            cap: 7,
            truncated: false,
        };
        select(
            &index,
            &sc_db::Design::new(),
            &q,
            &Job::new(None),
            &mut selected,
        )
        .unwrap();
        assert!(selected.truncated);
        result.push(selected.heap.into_sorted_vec());
    }
    assert_eq!(result[0], result[1]);
    assert_eq!(
        result[0]
            .iter()
            .map(|leaf| leaf.object.unwrap().raw)
            .collect::<Vec<_>>(),
        (0..7).collect::<Vec<_>>()
    );
}
