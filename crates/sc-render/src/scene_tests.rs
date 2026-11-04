#![allow(clippy::unwrap_used, reason = "bounded protocol test fixtures")]
use crate::{Rect, Scene, SceneError, SceneVisibility, Viewport};
use sc_view::{
    LeaseId, ObjectId, ObjectKind, ObjectRef, RequestId, SessionId, ViewKey,
    cache::ReplyHandle,
    client::{ResponseDecoder, TileReply, ViewReply},
    frame::{Frame, FrameKind, encode_frame},
    limits::Limits,
    request::{LayerKind, Request, TileQuery},
    response::{QueryResult, TileMetadata},
    tile::{RecordValue, Tile, TileRecord, encode_tile},
};

fn key() -> ViewKey {
    ViewKey {
        session: SessionId([7; 16]),
        design: 1,
        generation: 2,
        epoch: 3,
        revision: 0,
    }
}
fn object(raw: u32) -> ObjectId {
    ObjectId {
        kind: ObjectKind::Instance,
        raw,
    }
}
fn record(raw: Option<u32>, bounds: [i32; 4]) -> TileRecord {
    TileRecord {
        layer: LayerKind::Instances,
        object: raw.map(object),
        coordinates: bounds,
        value: RecordValue::Rectangle,
    }
}
fn tile(records: Vec<TileRecord>) -> Tile {
    Tile {
        key: key(),
        tile_id: 42,
        lod: 3,
        records,
        label_pool: vec![],
    }
}
fn framed(kind: FrameKind, payload: Vec<u8>) -> Vec<u8> {
    encode_frame(
        &Frame {
            kind,
            request_id: 1,
            payload,
        },
        &Limits::default(),
    )
    .unwrap()
}
fn decoder(tile: &Tile) -> ResponseDecoder {
    let mut decoder = ResponseDecoder::new(Limits::default()).unwrap();
    decoder
        .expect(
            RequestId(1),
            &Request::TileQuery(TileQuery {
                min_area: 0,
                bounds: sc_view::request::TileBounds::Clipped,
                key: tile.key,
                lease: LeaseId(1),
                rect: sc_core::geom::Rect::new(
                    sc_core::geom::Point {
                        x: i32::MIN,
                        y: i32::MIN,
                    },
                    sc_core::geom::Point {
                        x: i32::MAX,
                        y: i32::MAX,
                    },
                ),
                lod: tile.lod,
                max_records: u32::try_from(tile.records.len().max(100)).unwrap(),
                layers: LayerKind::ALL.to_vec(),
            }),
        )
        .unwrap();
    decoder
}
fn metadata(key: ViewKey, tile_id: u64) -> Vec<u8> {
    framed(
        FrameKind::Json,
        serde_json::to_vec(&serde_json::json!({
        "jsonrpc": "2.0", "id": "1", "result": QueryResult {
            key, data: TileMetadata { tile_id, unavailable_layers: vec![], technology_layers: vec![sc_view::response::TechnologyLayer { id: 42, name: "metal42".into(), kind: sc_view::response::TechnologyLayerKind::Routing, direction: None, stack_order: 42, lower_routing_layer: None, content: sc_view::response::LayerContent::Unknown }] },
            truncated: false, next: None } }))
        .unwrap(),
    )
}
#[allow(
    clippy::needless_pass_by_value,
    reason = "test helper destroys the source tile after canonical decoding"
)]
fn reply(tile: Tile) -> ReplyHandle<TileReply> {
    let mut decoder = decoder(&tile);
    assert!(
        decoder
            .feed(&metadata(tile.key, tile.tile_id))
            .unwrap()
            .is_empty()
    );
    let result = decoder
        .feed(&framed(
            FrameKind::Tile,
            encode_tile(&tile, &Limits::default()).unwrap(),
        ))
        .unwrap();
    let (_, result) = result.into_iter().next().unwrap();
    let ViewReply::Tile(value) = result.unwrap() else {
        panic!("tile response")
    };
    value
}

#[test]
fn cover_marquee_deduplicates_across_tiles_in_source_order() {
    use crate::{CoverRegion, SceneCover};
    let scene = Scene::from_tile(
        key(),
        reply(tile(vec![
            record(Some(2), [4, 1, 16, 9]),
            record(Some(7), [6, 2, 18, 8]),
        ])),
    )
    .unwrap();
    let region = |x| CoverRegion {
        scene: scene.clone(),
        clip: Rect {
            x,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        },
        layer: LayerKind::Instances,
    };
    let cover = SceneCover::new(key(), vec![region(10.0), region(0.0)]).unwrap();
    let visible = SceneVisibility::default();
    let area = Rect {
        x: 0.0,
        y: 0.0,
        width: 20.0,
        height: 10.0,
    };
    assert_eq!(
        cover.pick_many(area, &visible),
        vec![
            ObjectRef {
                key: key(),
                object: object(2)
            },
            ObjectRef {
                key: key(),
                object: object(7)
            },
        ]
    );
    assert_eq!(
        cover.pick([10.0, 5.0], 0.0, &visible),
        Some(ObjectRef {
            key: key(),
            object: object(7),
        })
    );
    assert_eq!(
        cover.pick_many(
            Rect {
                x: f64::NAN,
                ..area
            },
            &visible
        ),
        []
    );
    assert_eq!(cover.pick([f64::NAN, 5.0], 0.0, &visible), None);
}

#[test]
fn coarse_pin_row_and_instance_unions_do_not_paint_fake_shapes() {
    let mut pin = record(None, [0, 0, 100, 100]);
    pin.layer = LayerKind::Pins;
    let mut row = record(None, [0, 0, 100, 100]);
    row.layer = LayerKind::Rows;
    let instance = record(None, [0, 0, 100, 100]);
    let mut aggregate = tile(vec![row, instance, pin]);
    aggregate.lod = 1;
    let scene = Scene::from_tile(key(), reply(aggregate)).unwrap();
    let cover = crate::SceneCover::new(
        key(),
        [LayerKind::Rows, LayerKind::Instances, LayerKind::Pins]
            .into_iter()
            .map(|layer| crate::CoverRegion {
                scene: scene.clone(),
                layer,
                clip: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 100.0,
                },
            })
            .collect(),
    )
    .unwrap();
    for (cell_pins, port_pins) in [(false, true), (true, false), (true, true)] {
        let mut visibility = SceneVisibility::default();
        visibility.cell_pins = cell_pins;
        visibility.port_pins = port_pins;
        let ctx = crate::style::test_tokens::context();
        ctx.set_pixels_per_point(1.5);
        let mut viewport = Viewport::physical();
        viewport.pan(egui::vec2(20.25, 180.25));
        viewport.zoom_at(2.5, egui::pos2(20.25, 180.25));
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                crate::draw_scene_cover(
                    ui,
                    &cover,
                    &mut viewport,
                    &[],
                    &visibility,
                    crate::CanvasTool::Select,
                );
            },
        );
        assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.fill == crate::canvas::MACRO.gamma_multiply(0.62) || [crate::canvas::MACRO, crate::canvas::ROW, crate::canvas::CELL].contains(&rect.stroke.color))), "coarse bounding unions must not paint as pins, rows or cell outlines");
        output.drop_without_applying_deltas();
    }
}

#[test]
fn cover_paints_full_bounds_under_partition_clips_and_one_selection_outline() {
    use crate::{CoverRegion, SceneCover};
    let scene = Scene::from_tile(key(), reply(tile(vec![record(Some(2), [4, 1, 10, 9])]))).unwrap();
    let cover = SceneCover::new(
        key(),
        vec![CoverRegion {
            scene,
            layer: LayerKind::Instances,
            clip: Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
        }],
    )
    .unwrap();
    let ctx = crate::style::test_tokens::context();
    ctx.set_pixels_per_point(1.5);
    let mut viewport = Viewport::physical();
    viewport.pan(egui::vec2(20.25, 180.25));
    viewport.zoom_at(2.5, egui::pos2(20.25, 180.25));
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 400.0),
            )),
            ..Default::default()
        },
        |ui| {
            crate::draw_scene_cover(
                ui,
                &cover,
                &mut viewport,
                &[ObjectRef {
                    key: key(),
                    object: object(2),
                }],
                &SceneVisibility::default(),
                crate::CanvasTool::Select,
            );
        },
    );
    let source: Vec<_> = output
        .shapes
        .iter()
        .filter(|shape| {
            matches!(
                &shape.shape, egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::CELL
            )
        })
        .collect();
    let selected: Vec<_> = output.shapes.iter().filter(|shape| matches!(
        &shape.shape, egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::SELECTED
    )).collect();
    assert_eq!(source.len(), 1);
    let egui::Shape::Rect(rect) = &source[0].shape else {
        unreachable!()
    };
    let edge = viewport.world_to_screen([10.0, 5.0]).x;
    assert_eq!(rect.rect.right(), edge);
    assert_eq!(source[0].clip_rect.right(), edge);
    assert_eq!(selected.len(), 1);
    let egui::Shape::Rect(highlight) = &selected[0].shape else {
        unreachable!()
    };
    assert!(highlight.rect.right() > edge);
    assert!(selected[0].clip_rect.right() > edge);
    output.drop_without_applying_deltas();
}

#[test]
fn cover_rejects_mixed_view_keys() {
    let mut other = tile(vec![]);
    other.key.epoch += 1;
    let other_key = other.key;
    let scene = Scene::from_tile(other_key, reply(other)).unwrap();
    let result = crate::SceneCover::new(
        key(),
        vec![crate::CoverRegion {
            scene,
            clip: Rect {
                x: -10.0,
                y: -10.0,
                width: 10.0,
                height: 10.0,
            },
            layer: LayerKind::Instances,
        }],
    );
    assert!(
        matches!(result, Err(SceneError::WrongKey { expected, actual }) if expected == key() && actual == other_key)
    );
}

#[test]
fn retirement_restoration_rejects_different_owners_and_cover_keys() {
    let first = Scene::from_tile(key(), reply(tile(vec![]))).unwrap();
    let second = Scene::from_tile(key(), reply(tile(vec![]))).unwrap();
    let second_handle = second.clone().into_retirement().0;
    let (handle, restore) = first.into_retirement();
    let Err((restore, returned)) = restore.restore(second_handle) else {
        panic!("different tile owner was accepted")
    };
    drop(returned);
    let Ok(first) = restore.restore(handle) else {
        panic!("original owner was refused")
    };
    let mut other = tile(vec![]);
    other.key.epoch += 1;
    let other_scene = Scene::from_tile(other.key, reply(other)).unwrap();
    let cover = crate::SceneCover::new(
        key(),
        vec![crate::CoverRegion {
            scene: first.clone(),
            clip: Rect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
            layer: LayerKind::Instances,
        }],
    )
    .unwrap();
    let mut parts = cover.into_parts();
    *parts.scenes_mut().next().unwrap() = other_scene;
    let Err(mut parts) = parts.restore() else {
        panic!("different view was accepted")
    };
    *parts.scenes_mut().next().unwrap() = first;
    assert!(parts.restore().is_ok());
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one witness covers invalid and adjacent region partitions"
)]
fn cover_requires_finite_positive_disjoint_same_layer_regions() {
    let scene = Scene::from_tile(key(), reply(tile(vec![]))).unwrap();
    let region = |clip, layer| crate::CoverRegion {
        scene: scene.clone(),
        clip,
        layer,
    };
    let base = Rect {
        x: 0.0,
        y: 0.0,
        width: 10.0,
        height: 10.0,
    };
    for invalid in [
        Rect {
            x: f64::NAN,
            ..base
        },
        Rect {
            y: f64::INFINITY,
            ..base
        },
        Rect {
            x: f64::MAX,
            width: f64::MAX,
            ..base
        },
        Rect { width: 0.0, ..base },
        Rect {
            height: -1.0,
            ..base
        },
    ] {
        assert!(matches!(
            crate::SceneCover::new(key(), vec![region(invalid, LayerKind::Instances)]),
            Err(SceneError::InvalidCoverRegion { index: 0 })
        ));
    }
    for overlap in [base, Rect { x: 9.0, ..base }] {
        assert!(matches!(
            crate::SceneCover::new(
                key(),
                vec![
                    region(base, LayerKind::Instances),
                    region(overlap, LayerKind::Instances)
                ]
            ),
            Err(SceneError::OverlappingCoverRegions { .. })
        ));
    }
    assert!(
        crate::SceneCover::new(
            key(),
            vec![
                region(base, LayerKind::Instances),
                region(Rect { x: 10.0, ..base }, LayerKind::Instances),
                region(base, LayerKind::Pins),
            ]
        )
        .is_ok()
    );
    // A child replaces the center of its parent using disjoint masks.
    let masks = [
        Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 4.0,
        },
        Rect {
            x: 0.0,
            y: 6.0,
            width: 10.0,
            height: 4.0,
        },
        Rect {
            x: 0.0,
            y: 4.0,
            width: 4.0,
            height: 2.0,
        },
        Rect {
            x: 6.0,
            y: 4.0,
            width: 4.0,
            height: 2.0,
        },
        Rect {
            x: 4.0,
            y: 4.0,
            width: 2.0,
            height: 2.0,
        },
    ];
    assert!(
        crate::SceneCover::new(
            key(),
            masks
                .into_iter()
                .map(|clip| region(clip, LayerKind::Instances))
                .collect()
        )
        .is_ok()
    );
}

#[test]
fn cover_cell_pin_preference_searches_past_non_instance_candidates() {
    let actual = record(Some(1), [0, 0, 10, 10]);
    let mut non_instance = record(None, [0, 0, 10, 10]);
    non_instance.object = Some(ObjectId {
        kind: ObjectKind::Pin,
        raw: 8,
    });
    let mut pin = non_instance.clone();
    pin.layer = LayerKind::Pins;
    pin.object = Some(ObjectId {
        kind: ObjectKind::Pin,
        raw: 7,
    });
    let scene = Scene::from_tile(
        key(),
        reply(tile(vec![
            actual.clone(),
            non_instance.clone(),
            pin.clone(),
        ])),
    )
    .unwrap();
    let region = |layer| crate::CoverRegion {
        scene: scene.clone(),
        layer,
        clip: Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        },
    };
    let cover = crate::SceneCover::new(
        key(),
        vec![region(LayerKind::Instances), region(LayerKind::Pins)],
    )
    .unwrap();
    assert_eq!(
        cover.pick([5.0, 5.0], 0.0, &SceneVisibility::default()),
        Some(ObjectRef {
            key: key(),
            object: object(1)
        })
    );
    let mut hidden = SceneVisibility::default();
    hidden.set(LayerKind::Instances, false);
    assert_eq!(
        cover.pick([5.0, 5.0], 0.0, &hidden).unwrap().object,
        pin.object.unwrap()
    );
    let scene = Scene::from_tile(key(), reply(tile(vec![non_instance, pin.clone()]))).unwrap();
    let regions = [LayerKind::Instances, LayerKind::Pins]
        .into_iter()
        .map(|layer| crate::CoverRegion {
            scene: scene.clone(),
            layer,
            clip: Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
        })
        .collect();
    let cover = crate::SceneCover::new(key(), regions).unwrap();
    assert_eq!(
        cover
            .pick([5.0, 5.0], 0.0, &SceneVisibility::default())
            .unwrap()
            .object,
        pin.object.unwrap()
    );
    let mut io = pin;
    io.object = Some(ObjectId {
        kind: ObjectKind::IoPin,
        raw: 9,
    });
    let scene = Scene::from_tile(key(), reply(tile(vec![actual, io.clone()]))).unwrap();
    let regions = [LayerKind::Instances, LayerKind::Pins]
        .into_iter()
        .map(|layer| crate::CoverRegion {
            scene: scene.clone(),
            layer,
            clip: Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
        })
        .collect();
    let cover = crate::SceneCover::new(key(), regions).unwrap();
    assert_eq!(
        cover
            .pick([5.0, 5.0], 0.0, &SceneVisibility::default())
            .unwrap()
            .object,
        io.object.unwrap()
    );
}

#[test]
fn cover_cell_pin_preference_preserves_region_source_order() {
    let mut pin = record(None, [0, 0, 10, 10]);
    pin.layer = LayerKind::Pins;
    pin.object = Some(ObjectId {
        kind: ObjectKind::Pin,
        raw: 7,
    });
    let scene = Scene::from_tile(
        key(),
        reply(tile(vec![
            record(Some(9), [0, 0, 10, 10]),
            record(Some(1), [0, 0, 10, 10]),
            pin,
        ])),
    )
    .unwrap();
    let cover = crate::SceneCover::new(
        key(),
        [LayerKind::Instances, LayerKind::Pins]
            .into_iter()
            .map(|layer| crate::CoverRegion {
                scene: scene.clone(),
                layer,
                clip: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 10.0,
                    height: 10.0,
                },
            })
            .collect(),
    )
    .unwrap();
    let visible = SceneVisibility::default();
    assert_eq!(
        scene.pick([5.0, 5.0], 0.0, &visible).unwrap().object,
        object(1)
    );
    assert_eq!(
        cover.pick([5.0, 5.0], 0.0, &visible).unwrap().object,
        object(1)
    );
}

#[test]
fn cover_point_hits_match_untiled_scene_at_shared_and_exterior_edges() {
    let records = vec![
        record(Some(1), [-10, -10, 0, 0]),
        record(Some(2), [0, 0, 10, 10]),
    ];
    let full = Scene::from_tile(key(), reply(tile(records.clone()))).unwrap();
    let left = Scene::from_tile(key(), reply(tile(vec![records[0].clone()]))).unwrap();
    let right = Scene::from_tile(key(), reply(tile(vec![records[1].clone()]))).unwrap();
    let cover = crate::SceneCover::new(
        key(),
        vec![
            crate::CoverRegion {
                scene: right,
                layer: LayerKind::Instances,
                clip: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 10.0,
                    height: 10.0,
                },
            },
            crate::CoverRegion {
                scene: left,
                layer: LayerKind::Instances,
                clip: Rect {
                    x: -10.0,
                    y: -10.0,
                    width: 10.0,
                    height: 10.0,
                },
            },
        ],
    )
    .unwrap();
    let visible = SceneVisibility::default();
    for point in [
        [0.0, -5.0],
        [-5.0, 0.0],
        [0.0, 0.0],
        [-10.0, -10.0],
        [10.0, 10.0],
    ] {
        assert_eq!(
            cover.pick(point, 0.0, &visible),
            full.pick(point, 0.0, &visible),
            "{point:?}"
        );
    }
}

#[test]
fn cover_point_hits_match_untiled_scene_at_signed_domain_extremes() {
    for (lo, hi) in [(i32::MIN, i32::MIN + 10), (i32::MAX - 10, i32::MAX)] {
        let source = record(Some(3), [lo, lo, hi, hi]);
        let full = Scene::from_tile(key(), reply(tile(vec![source]))).unwrap();
        let cover = crate::SceneCover::new(
            key(),
            vec![crate::CoverRegion {
                scene: full.clone(),
                layer: LayerKind::Instances,
                clip: Rect {
                    x: f64::from(lo),
                    y: f64::from(lo),
                    width: 10.0,
                    height: 10.0,
                },
            }],
        )
        .unwrap();
        for coordinate in [lo, hi] {
            let point = [f64::from(coordinate); 2];
            assert_eq!(
                cover.pick(point, 0.0, &SceneVisibility::default()),
                full.pick(point, 0.0, &SceneVisibility::default())
            );
        }
    }
}

#[test]
fn adjacent_cover_tiles_paint_shared_source_and_label_at_one_position() {
    let mut label = record(Some(2), [0, 0, 100, 30]);
    label.layer = LayerKind::Labels;
    label.value = RecordValue::Label(0);
    let mut tile = tile(vec![record(Some(2), [0, 0, 100, 30]), label]);
    tile.label_pool = b"\x04\0cell".to_vec();
    let scene = Scene::from_tile(key(), reply(tile)).unwrap();
    let mut regions = Vec::new();
    for layer in [LayerKind::Instances, LayerKind::Labels] {
        for x in [0.0, 50.0] {
            regions.push(crate::CoverRegion {
                scene: scene.clone(),
                layer,
                clip: Rect {
                    x,
                    y: 0.0,
                    width: 50.0,
                    height: 30.0,
                },
            });
        }
    }
    let cover = crate::SceneCover::new(key(), regions).unwrap();
    let ctx = crate::style::test_tokens::context();
    let mut viewport = Viewport::physical();
    viewport.pan(egui::vec2(20.25, 100.25));
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 400.0),
            )),
            ..Default::default()
        },
        |ui| {
            crate::draw_scene_cover(
                ui,
                &cover,
                &mut viewport,
                &[],
                &SceneVisibility::default(),
                crate::CanvasTool::Select,
            );
        },
    );
    let rects: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::CELL => {
                Some((shape.clip_rect, rect.rect))
            }
            _ => None,
        })
        .collect();
    let labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == "cell" => {
                Some((shape.clip_rect, text.pos))
            }
            _ => None,
        })
        .collect();
    assert_eq!(rects.len(), 2);
    assert_eq!(rects[0].1, rects[1].1);
    assert_eq!(rects[0].0.right(), rects[1].0.left());
    assert_eq!(labels.len(), 2);
    assert_eq!(labels[0].1, labels[1].1);
    assert_eq!(labels[0].0.right(), labels[1].0.left());
    output.drop_without_applying_deltas();
}

#[test]
fn long_wire_cover_keeps_four_source_outlines_and_disjoint_translucent_fills() {
    let mut wire = record(Some(2), [-100, 0, 300, 20]);
    wire.layer = LayerKind::Routes;
    wire.value = RecordValue::LayerRectangle(42);
    let scene = Scene::from_tile(key(), reply(tile(vec![wire]))).unwrap();
    let cover = crate::SceneCover::new(
        key(),
        (0..4)
            .map(|index| crate::CoverRegion {
                scene: scene.clone(),
                layer: LayerKind::Routes,
                clip: Rect {
                    x: -100.0 + f64::from(index) * 100.0,
                    y: 0.0,
                    width: 100.0,
                    height: 20.0,
                },
            })
            .collect(),
    )
    .unwrap();
    let ctx = crate::style::test_tokens::context();
    let mut style = (*crate::style_for(&ctx)).clone();
    style.unknown.fill = crate::canvas::MACRO.gamma_multiply(0.15);
    style.unknown.pattern = crate::FillPattern::Horizontal;
    crate::install_style(&ctx, std::sync::Arc::new(style));
    for zoom in [1.0, 1.5, 2.0] {
        let mut viewport = Viewport::physical();
        viewport.pan(egui::vec2(220.0, 150.0));
        viewport.zoom_at(zoom, egui::pos2(220.0, 150.0));
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                crate::draw_scene_cover(
                    ui,
                    &cover,
                    &mut viewport,
                    &[],
                    &SceneVisibility::default(),
                    crate::CanvasTool::Select,
                );
            },
        );
        let outlines: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::MACRO => {
                    Some((item.clip_rect, rect.rect))
                }
                _ => None,
            })
            .collect();
        assert_eq!(outlines.len(), 4);
        assert!(
            outlines.iter().all(|(_, rect)| *rect == outlines[0].1),
            "a tile intersection must never become a wire endpoint"
        );
        for pair in outlines.windows(2) {
            assert_eq!(pair[0].0.right(), pair[1].0.left());
        }
        let meshes: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Mesh(mesh) => Some(mesh),
                _ => None,
            })
            .collect();
        assert_eq!(meshes.len(), 4);
        assert!(
            meshes
                .iter()
                .all(|mesh| mesh.vertices.len() == 4 && mesh.indices.len() == 6)
        );
        output.drop_without_applying_deltas();
    }
}

#[test]
fn cover_paints_only_same_key_inspection_overlay() {
    let scene = Scene::from_tile(key(), reply(tile(vec![]))).unwrap();
    let cover = crate::SceneCover::new(
        key(),
        vec![crate::CoverRegion {
            scene,
            clip: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
            layer: LayerKind::Instances,
        }],
    )
    .unwrap();
    let geometry = sc_view::response::EndpointGeometry::Available {
        source: ObjectId {
            kind: ObjectKind::IoPin,
            raw: 7,
        },
        bounds: [10, 20, 30, 40],
        anchor: [10, 20],
        technology_layer: None,
    };
    let frame = |reference| {
        let ctx = crate::style::test_tokens::context();
        let mut viewport = Viewport::physical();
        viewport.pan(egui::vec2(20.0, 180.0));
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                crate::draw_scene_cover_with_overlay(
                    ui,
                    &cover,
                    &mut viewport,
                    &[],
                    &SceneVisibility::default(),
                    crate::CanvasTool::Select,
                    Some(crate::InspectionOverlay::Endpoint {
                        object: reference,
                        geometry,
                    }),
                );
            },
        );
        let count = output
            .shapes
            .iter()
            .filter(|shape| {
                matches!(&shape.shape,
            egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::MACRO)
            })
            .count();
        output.drop_without_applying_deltas();
        count
    };
    let reference = ObjectRef {
        key: key(),
        object: object(0),
    };
    assert_eq!(frame(reference), 1);
    let mut stale = reference;
    stale.key.epoch += 1;
    assert_eq!(frame(stale), 0);
}

#[test]
fn real_scene_keeps_scoped_source_ids_including_zero_and_aggregate_none() {
    let source = reply(tile(vec![
        record(Some(0), [-80, 20, -30, 45]),
        record(None, [50, 60, 70, 80]),
    ]));
    let geometry_address = source.tile.records.as_ptr();
    let scene = Scene::from_tile(key(), source.clone()).unwrap();
    assert_eq!(scene.records().as_ptr(), geometry_address);
    drop(source);
    assert_eq!(
        scene.bounds(),
        Some(Rect {
            x: -80.0,
            y: 20.0,
            width: 150.0,
            height: 60.0
        })
    );
    assert_eq!(
        scene.pick([-70.0, 30.0], 0.0, &SceneVisibility::default()),
        Some(ObjectRef {
            key: key(),
            object: object(0)
        })
    );
    assert_eq!(
        scene.pick([60.0, 70.0], 0.0, &SceneVisibility::default()),
        None
    );
    let mut other = key();
    other.session = SessionId([8; 16]);
    other.revision = 9;
    let mut source = tile(vec![record(Some(0), [-80, 20, -30, 45])]);
    source.key = other;
    let second = Scene::from_tile(other, reply(source)).unwrap();
    assert_ne!(
        scene.pick([-70.0, 30.0], 0.0, &SceneVisibility::default()),
        second.pick([-70.0, 30.0], 0.0, &SceneVisibility::default())
    );
    assert_eq!(scene.records()[0].coordinates, [-80, 20, -30, 45]);
}

#[test]
fn physical_fit_preserves_asymmetric_projected_bounds_and_positive_y_up() {
    let scene = Scene::from_tile(
        key(),
        reply(tile(vec![record(Some(5), [-700, -30, -610, 180])])),
    )
    .unwrap();
    let bounds = scene.bounds().unwrap();
    assert_eq!(
        bounds,
        Rect {
            x: -700.0,
            y: -30.0,
            width: 90.0,
            height: 210.0
        }
    );
    let canvas = egui::Rect::from_min_size(egui::pos2(20.0, 30.0), egui::vec2(800.0, 600.0));
    let mut viewport = Viewport::physical();
    viewport.fit(bounds, canvas);
    let low = viewport.world_to_screen([-700.0, -30.0]);
    let high = viewport.world_to_screen([-610.0, 180.0]);
    assert!(low.x < high.x && low.y > high.y);
    assert!(canvas.contains(low) && canvas.contains(high));
    let visible = viewport.visible_bounds(canvas);
    assert!(visible.contains([-700.0, -30.0]) && visible.contains([-610.0, 180.0]));
}

#[test]
fn physical_large_dbu_roundtrip_pan_and_zoom_preserve_pointer() {
    let canvas = egui::Rect::from_min_size(egui::pos2(20.0, 30.0), egui::vec2(800.0, 600.0));
    let mut viewport = Viewport::physical();
    viewport.fit(
        Rect {
            x: f64::from(i32::MIN),
            y: f64::from(i32::MIN),
            width: f64::from(i32::MAX) - f64::from(i32::MIN),
            height: f64::from(i32::MAX) - f64::from(i32::MIN),
        },
        canvas,
    );
    for p in [[f64::from(i32::MIN); 2], [f64::from(i32::MAX); 2]] {
        assert!(canvas.contains(viewport.world_to_screen(p)));
    }
    let pointer = egui::pos2(201.0, 432.0);
    let before = viewport.screen_to_world(pointer);
    viewport.zoom_at(13.0, pointer);
    assert!(viewport.world_to_screen(before).distance(pointer) < 0.001);
    viewport.pan(egui::vec2(-40.0, 30.0));
    assert!(
        viewport
            .world_to_screen(before)
            .distance(pointer + egui::vec2(-40.0, 30.0))
            < 0.001
    );
    viewport.fit(
        Rect {
            x: 2_000_000_000.0,
            y: -2_000_000_000.0,
            width: 100.0,
            height: 200.0,
        },
        canvas,
    );
    let point = [2_000_000_012.0, -1_999_999_900.0];
    let roundtrip = viewport.screen_to_world(viewport.world_to_screen(point));
    assert!((point[0] - roundtrip[0]).abs() < 0.0001 && (point[1] - roundtrip[1]).abs() < 0.0001);
}

#[test]
fn paint_records_preserves_borrowed_forward_reverse_and_same_layer_order() {
    let first = record(Some(9), [0, 0, 10, 10]);
    let second = record(Some(1), [0, 0, 10, 10]);
    let mut pin = record(Some(8), [0, 0, 10, 10]);
    pin.layer = LayerKind::Pins;
    for records in [
        vec![],
        vec![first.clone()],
        vec![first.clone(), second.clone(), pin.clone()],
        vec![pin, first, second],
    ] {
        let scene = Scene::from_tile(key(), reply(tile(records))).unwrap();
        let expected = if scene.records().len() > 1 {
            vec![9, 1, 8]
        } else {
            scene
                .records()
                .iter()
                .map(|record| record.object.unwrap().raw)
                .collect()
        };
        let forward: Vec<_> = scene.paint_records().collect();
        assert_eq!(
            forward
                .iter()
                .map(|record| record.object.unwrap().raw)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            scene
                .paint_records()
                .rev()
                .map(|record| record.object.unwrap().raw)
                .collect::<Vec<_>>(),
            expected.into_iter().rev().collect::<Vec<_>>()
        );
        for record in forward {
            assert!(
                scene
                    .records()
                    .iter()
                    .any(|source| std::ptr::eq(source, record))
            );
        }
    }
}

#[test]
fn technology_shapes_paint_obstructions_below_connections_and_labels_last() {
    let records = [
        LayerKind::Instances,
        LayerKind::Pins,
        LayerKind::Labels,
        LayerKind::Routes,
        LayerKind::Vias,
        LayerKind::PowerPins,
        LayerKind::CellObstructions,
    ]
    .map(|layer| TileRecord {
        layer,
        object: None,
        coordinates: [0, 0, 10, 10],
        value: match layer {
            LayerKind::Labels => RecordValue::Label(0),
            LayerKind::Instances => RecordValue::Rectangle,
            _ => RecordValue::LayerRectangle(42),
        },
    });
    let mut source = tile(records.to_vec());
    source.label_pool = vec![1, 0, b'x'];
    let scene = Scene::from_tile(key(), reply(source)).unwrap();
    let expected = [
        LayerKind::Instances,
        LayerKind::CellObstructions,
        LayerKind::Routes,
        LayerKind::Pins,
        LayerKind::PowerPins,
        LayerKind::Vias,
        LayerKind::Labels,
    ];
    assert_eq!(
        scene
            .paint_records()
            .map(|record| record.layer)
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        scene
            .paint_records()
            .rev()
            .map(|record| record.layer)
            .collect::<Vec<_>>(),
        expected.into_iter().rev().collect::<Vec<_>>()
    );
}

#[test]
fn canonical_paint_order_hidden_layers_and_marquee_agree() {
    let mut pin = record(Some(8), [-5, -5, 10, 10]);
    pin.layer = LayerKind::Pins;
    for records in [
        vec![
            pin.clone(),
            record(Some(9), [-5, -5, 10, 10]),
            record(Some(1), [-5, -5, 10, 10]),
        ],
        vec![
            record(Some(9), [-5, -5, 10, 10]),
            record(Some(1), [-5, -5, 10, 10]),
            pin,
        ],
    ] {
        let scene = Scene::from_tile(key(), reply(tile(records))).unwrap();
        let mut visible = SceneVisibility::default();
        assert_eq!(scene.pick([0.0, 0.0], 0.0, &visible).unwrap().object.raw, 8);
        visible.set(LayerKind::Pins, false);
        assert_eq!(scene.pick([0.0, 0.0], 0.0, &visible).unwrap().object.raw, 1);
        let area = Rect {
            x: -1.0,
            y: -1.0,
            width: 2.0,
            height: 2.0,
        };
        assert_eq!(
            scene
                .pick_many(area, &visible)
                .iter()
                .map(|id| id.object.raw)
                .collect::<Vec<_>>(),
            vec![9, 1]
        );
        visible.set(LayerKind::Instances, false);
        assert_eq!(scene.pick([0.0, 0.0], 0.0, &visible), None);
        assert_eq!(scene.pick_many(area, &visible), []);
    }
}

#[test]
fn scene_borrows_actual_label_offsets_and_retains_pool_lifetime() {
    let mut text = record(Some(2), [100, 200, 300, 400]);
    text.layer = LayerKind::Labels;
    text.value = RecordValue::Label(5);
    let mut source = tile(vec![text]);
    source.label_pool = b"\x03\0old\x05\0hello".to_vec();
    let scene = Scene::from_tile(key(), reply(source)).unwrap();
    assert_eq!(scene.label(5), Some("hello"));
    assert_eq!(scene.label(0), Some("old"));
    assert_eq!(scene.label(1), None);
    assert_eq!(scene.label(u32::MAX), None);
}

#[test]
fn invalid_geometry_and_wrong_display_key_are_rejected() {
    let error =
        Scene::from_tile(key(), reply(tile(vec![record(Some(3), [20, 0, 10, 5])]))).unwrap_err();
    assert_eq!(
        error,
        SceneError::InvalidRecord {
            index: 0,
            reason: crate::RecordError::ReversedOrEmptyBounds
        }
    );
    let mut wrong = key();
    wrong.epoch += 1;
    assert_eq!(
        Scene::from_tile(wrong, reply(tile(vec![]))).unwrap_err(),
        SceneError::WrongKey {
            expected: wrong,
            actual: key()
        }
    );
    let mut bad = record(Some(3), [0, 0, 1, 1]);
    bad.value = RecordValue::LogicalSegment;
    assert_eq!(
        Scene::from_tile(key(), reply(tile(vec![bad]))).unwrap_err(),
        SceneError::InvalidRecord {
            index: 0,
            reason: crate::RecordError::LayerValueMismatch
        }
    );
}

#[test]
fn mismatched_metadata_never_produces_scene_input() {
    let tile = tile(vec![record(Some(3), [0, 0, 1, 1])]);
    let mut decoder = decoder(&tile);
    assert!(decoder.feed(&metadata(tile.key, 99)).unwrap().is_empty());
    let error = decoder
        .feed(&framed(
            FrameKind::Tile,
            encode_tile(&tile, &Limits::default()).unwrap(),
        ))
        .unwrap_err();
    assert_eq!(error.message, "tile id does not match metadata");
    let mut decoder = self::decoder(&tile);
    let mut wrong = key();
    wrong.epoch += 1;
    let error = decoder.feed(&metadata(wrong, 42)).unwrap_err();
    assert_eq!(error.message, "response key does not match request");
}

#[test]
fn logical_segment_is_explicit_and_density_is_reported_unsupported() {
    let mut segment = record(Some(4), [0, 0, 100, 50]);
    segment.layer = LayerKind::LogicalConnections;
    segment.value = RecordValue::LogicalSegment;
    let mut density = record(None, [0, 0, 10, 10]);
    density.layer = LayerKind::Density;
    density.value = RecordValue::Density(0.5);
    let scene = Scene::from_tile(key(), reply(tile(vec![segment, density]))).unwrap();
    assert_eq!(
        scene.unsupported_layers().collect::<Vec<_>>(),
        vec![LayerKind::Density]
    );
    let mut visible = SceneVisibility::default();
    visible.set(LayerKind::LogicalConnections, true);
    assert_eq!(
        scene.pick([50.0, 25.0], 1.0, &visible).unwrap().object,
        object(4)
    );
    assert_eq!(scene.pick([50.0, 40.0], 1.0, &visible), None);
    assert_eq!(
        scene.pick_many(
            Rect {
                x: 45.0,
                y: 20.0,
                width: 10.0,
                height: 10.0
            },
            &visible
        ),
        []
    );
    assert_eq!(
        scene.pick_many(
            Rect {
                x: 45.0,
                y: 0.0,
                width: 10.0,
                height: 10.0
            },
            &visible
        ),
        []
    );
}

#[test]
fn native_endpoint_overlay_rejects_incompatible_view_and_hidden_pins() {
    let scene = Scene::from_tile(key(), reply(tile(vec![]))).unwrap();
    let ctx = crate::style::test_tokens::context();
    let reference = ObjectRef {
        key: key(),
        object: ObjectId {
            kind: ObjectKind::Port,
            raw: 0,
        },
    };
    let geometry = sc_view::response::EndpointGeometry::Available {
        source: ObjectId {
            kind: ObjectKind::IoPin,
            raw: 7,
        },
        bounds: [10, 20, 30, 40],
        anchor: [10, 20],
        technology_layer: None,
    };
    let frame = |overlay, visible| {
        let mut viewport = Viewport::physical();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 500.0),
                )),
                ..Default::default()
            },
            |ui| {
                viewport.fit(
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 100.0,
                        height: 100.0,
                    },
                    ui.available_rect_before_wrap(),
                );
                crate::draw_scene_with_overlay(
                    ui,
                    &scene,
                    &mut viewport,
                    &[reference],
                    &visible,
                    crate::CanvasTool::Select,
                    Some(overlay),
                );
            },
        );
        output.textures_delta.clear();
        output
            .shapes
            .into_iter()
            .filter_map(|shape| match shape.shape {
                egui::Shape::Rect(rect)
                    if [crate::canvas::SELECTED, crate::canvas::MACRO]
                        .contains(&rect.stroke.color) =>
                {
                    Some((shape.clip_rect, rect.rect))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let overlay = crate::InspectionOverlay::Endpoint {
        object: reference,
        geometry,
    };
    let mut visible = SceneVisibility::default();
    let painted = frame(overlay, visible.clone());
    assert_eq!(
        painted.len(),
        2,
        "actual selected endpoint outlines missing"
    );
    assert!(painted[0].0.intersects(painted[0].1));
    let mut wrong = reference;
    wrong.key.session = SessionId([8; 16]);
    assert_eq!(
        frame(
            crate::InspectionOverlay::Endpoint {
                object: wrong,
                geometry
            },
            visible.clone()
        ),
        []
    );
    visible.set(LayerKind::Pins, false);
    assert_eq!(frame(overlay, visible.clone()), []);
    assert_eq!(overlay.pick([20.0, 30.0], 0.0, &visible), None);
}

fn assert_axis_aligned_scene_fits(coordinates: [i32; 4]) {
    let mut segment = record(Some(4), coordinates);
    segment.layer = LayerKind::LogicalConnections;
    segment.value = RecordValue::LogicalSegment;
    let scene = Scene::from_tile(key(), reply(tile(vec![segment]))).unwrap();
    let original_bounds = scene.bounds();
    let canvas = egui::Rect::from_min_size(egui::pos2(20.0, 30.0), egui::vec2(800.0, 600.0));
    let mut viewport = Viewport::physical();
    viewport.fit_scene(&scene, canvas);
    let [x0, y0, x1, y1] = coordinates.map(f64::from);
    for endpoint in [[x0, y0], [x1, y1]] {
        let screen = viewport.world_to_screen(endpoint);
        assert!(
            canvas.contains(screen),
            "endpoint {endpoint:?} is offscreen at {screen:?}"
        );
        let inverse = viewport.screen_to_world(screen);
        assert!(inverse.iter().all(|value| value.is_finite()));
        assert!((inverse[0] - endpoint[0]).abs() < 0.0001);
        assert!((inverse[1] - endpoint[1]).abs() < 0.0001);
    }
    assert!(viewport.scale().is_finite() && viewport.scale() > 0.0);
    assert_eq!(scene.bounds(), original_bounds);
    assert_eq!(scene.records()[0].coordinates, coordinates);
}

#[test]
fn horizontal_only_logical_scene_fits_both_endpoints_with_finite_inverse() {
    assert_axis_aligned_scene_fits([1_000_000, 2_000_000, 1_000_100, 2_000_000]);
}

#[test]
fn vertical_only_logical_scene_fits_both_endpoints_with_finite_inverse() {
    assert_axis_aligned_scene_fits([-2_000_000, 1_000_000, -2_000_000, 1_000_100]);
}

#[test]
fn scene_fit_keeps_empty_scene_and_rectangular_area_validation() {
    let scene = Scene::from_tile(key(), reply(tile(vec![]))).unwrap();
    assert_eq!(scene.bounds(), None);
    let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let mut viewport = Viewport::physical();
    let before = viewport.world_to_screen([123.0, 456.0]);
    viewport.fit_scene(&scene, canvas);
    assert_eq!(viewport.world_to_screen([123.0, 456.0]), before);
    for mut viewport in [Viewport::default(), Viewport::physical()] {
        let before = viewport.world_to_screen([123.0, 456.0]);
        for (width, height) in [(0.0, 100.0), (100.0, 0.0), (0.0, 0.0)] {
            viewport.fit(
                Rect {
                    x: 1_000_000.0,
                    y: 2_000_000.0,
                    width,
                    height,
                },
                canvas,
            );
            assert_eq!(viewport.world_to_screen([123.0, 456.0]), before);
        }
    }
}

#[test]
fn partial_and_truncated_metadata_stays_owned_with_the_scene() {
    let tile = tile(vec![record(Some(7), [-100, 25, -50, 40])]);
    let expected = QueryResult {
        key: key(),
        data: TileMetadata {
            tile_id: 42,
            unavailable_layers: vec![sc_view::response::LayerUnavailable {
                layer: LayerKind::Instances,
                reason: "unplaced objects have no geometry".into(),
                partial: true,
            }],
            technology_layers: vec![],
        },
        truncated: true,
        next: None,
    };
    let mut decoder = decoder(&tile);
    let bytes = framed(
        FrameKind::Json,
        serde_json::to_vec(&serde_json::json!({
        "jsonrpc": "2.0", "id": "1", "result": expected }))
        .unwrap(),
    );
    assert!(decoder.feed(&bytes).unwrap().is_empty());
    let replies = decoder
        .feed(&framed(
            FrameKind::Tile,
            encode_tile(&tile, &Limits::default()).unwrap(),
        ))
        .unwrap();
    let ViewReply::Tile(owned) = replies.into_iter().next().unwrap().1.unwrap() else {
        panic!("tile")
    };
    let scene = Scene::from_tile(key(), owned).unwrap();
    drop(decoder);
    assert_eq!(scene.metadata(), &expected);
    assert_eq!(
        scene.pick([-75.0, 30.0], 0.0, &SceneVisibility::default()),
        Some(ObjectRef {
            key: key(),
            object: object(7)
        })
    );
}

#[test]
fn invalid_marquee_never_selects_logical_geometry() {
    let mut segment = record(Some(4), [0, 0, 100, 50]);
    segment.layer = LayerKind::LogicalConnections;
    segment.value = RecordValue::LogicalSegment;
    let scene = Scene::from_tile(
        key(),
        reply(tile(vec![segment, record(Some(0), [20, 10, 40, 30])])),
    )
    .unwrap();
    let mut visible = SceneVisibility::default();
    visible.set(LayerKind::LogicalConnections, true);
    let area = Rect {
        x: 30.0,
        y: 15.0,
        width: -5.0,
        height: 10.0,
    };
    assert_eq!(scene.pick_many(area, &visible), []);
    assert_eq!(
        scene.pick_many(Rect { width: 5.0, ..area }, &visible),
        [ObjectRef {
            key: key(),
            object: object(0)
        }]
    );
    assert_eq!(
        scene.pick_many(
            Rect {
                x: f64::NAN,
                y: 0.0,
                width: 10.0,
                height: 10.0
            },
            &visible
        ),
        []
    );
    assert_eq!(
        scene.pick_many(
            Rect {
                x: 10.0,
                y: 10.0,
                width: -10.0,
                height: 10.0
            },
            &visible
        ),
        []
    );
}

#[test]
fn real_canvas_paints_only_supplied_geometry_labels_and_clipped_selection() {
    let mut label = record(Some(0), [-50, -30, 150, 90]);
    label.layer = LayerKind::Labels;
    label.value = RecordValue::Label(0);
    let mut source = tile(vec![record(Some(0), [-50, -30, 150, 90]), label]);
    source.label_pool = b"\x07\0actual0".to_vec();
    let scene = Scene::from_tile(key(), reply(source)).unwrap();
    let ctx = crate::style::test_tokens::context();
    let mut viewport = Viewport::physical();
    let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 400.0));
    viewport.fit(scene.bounds().unwrap(), bounds);
    let output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(bounds),
            ..Default::default()
        },
        |ui| {
            crate::draw_scene(
                ui,
                &scene,
                &mut viewport,
                &[ObjectRef {
                    key: key(),
                    object: object(0),
                }],
                &SceneVisibility::default(),
                crate::CanvasTool::Select,
            );
        },
    );
    let mut labels = vec![];
    let mut instance_shapes = vec![];
    let mut selected = vec![];
    for shape in &output.shapes {
        match &shape.shape {
            egui::Shape::Text(text) => labels.push(text.galley.job.text.as_str()),
            egui::Shape::Rect(rect)
                if rect.stroke.color == egui::Color32::from_rgb(210, 140, 240) =>
            {
                instance_shapes.push(rect.rect);
            }
            egui::Shape::Rect(rect)
                if rect.stroke.color == egui::Color32::from_rgb(240, 106, 82) =>
            {
                selected.push(rect.rect);
            }
            _ => {}
        }
        assert!(shape.clip_rect.min.x >= 0.0 && shape.clip_rect.max.x <= 500.0);
    }
    assert_eq!(labels, vec!["actual0"]);
    assert_eq!(instance_shapes.len(), 1);
    assert_eq!(selected.len(), 1);
    assert!(instance_shapes[0].min.y < instance_shapes[0].max.y);
    output.drop_without_applying_deltas();
}

fn paint_fixture(scene: &Scene, scale: f64, visibility: &SceneVisibility) -> egui::FullOutput {
    let ctx = crate::style::test_tokens::context();
    paint_fixture_with_context(&ctx, scene, scale, visibility)
}

#[test]
fn pin_categories_filter_overlapping_raw_zero_picking_and_paint() {
    let cell = ObjectId {
        kind: ObjectKind::Pin,
        raw: 0,
    };
    let port = ObjectId {
        kind: ObjectKind::IoPin,
        raw: 0,
    };
    let pins = [cell, port].map(|object| TileRecord {
        layer: LayerKind::Pins,
        object: Some(object),
        coordinates: [0, 0, 40, 40],
        value: RecordValue::Rectangle,
    });
    let scene = Scene::from_tile(key(), reply(tile(pins.to_vec()))).unwrap();
    let area = Rect {
        x: 1.0,
        y: 1.0,
        width: 20.0,
        height: 20.0,
    };
    let mut visible = SceneVisibility::default();
    for (ports, cells, expected) in [
        (true, true, vec![cell, port]),
        (false, true, vec![cell]),
        (true, false, vec![port]),
        (false, false, vec![]),
    ] {
        visible.port_pins = ports;
        visible.cell_pins = cells;
        let expected: Vec<_> = expected
            .into_iter()
            .map(|object| ObjectRef { key: key(), object })
            .collect();
        assert_eq!(
            scene.pick([10.0, 10.0], 0.0, &visible),
            expected.last().copied()
        );
        assert_eq!(scene.pick_many(area, &visible), []);
        let output = paint_fixture(&scene, 1.0, &visible);
        let fills = output
            .shapes
            .iter()
            .filter(|shape| {
                matches!(&shape.shape,
            egui::Shape::Rect(rect) if rect.fill == crate::canvas::MACRO.gamma_multiply(0.62))
            })
            .count();
        assert_eq!(fills, expected.len());
        output.drop_without_applying_deltas();
    }
    visible.port_pins = true;
    visible.cell_pins = true;
    visible.set(LayerKind::Pins, false);
    assert_eq!(scene.pick([10.0, 10.0], 0.0, &visible), None);
    assert_eq!(scene.pick_many(area, &visible), []);
    visible.set(LayerKind::Pins, true);
    assert_eq!(
        scene.pick([10.0, 10.0], 0.0, &visible),
        Some(ObjectRef {
            key: key(),
            object: port
        })
    );
}

#[test]
fn objectless_pin_aggregate_remains_unclassified() {
    let aggregate = TileRecord {
        layer: LayerKind::Pins,
        object: None,
        coordinates: [0, 0, 40, 40],
        value: RecordValue::Rectangle,
    };
    let scene = Scene::from_tile(key(), reply(tile(vec![aggregate]))).unwrap();
    let mut visible = SceneVisibility::default();
    for (ports, cells, master) in [
        (true, false, true),
        (false, true, true),
        (false, false, true),
        (true, true, false),
    ] {
        visible.port_pins = ports;
        visible.cell_pins = cells;
        visible.set(LayerKind::Pins, master);
        let output = paint_fixture(&scene, 1.0, &visible);
        let fills = output
            .shapes
            .iter()
            .filter(|shape| {
                matches!(&shape.shape,
            egui::Shape::Rect(rect) if rect.fill == crate::canvas::MACRO.gamma_multiply(0.62))
            })
            .count();
        assert_eq!(fills, usize::from(master && (ports || cells)));
        assert_eq!(scene.pick([10.0, 10.0], 0.0, &visible), None);
        output.drop_without_applying_deltas();
    }
}

#[test]
fn terminal_and_supply_access_share_layer_hue_but_have_distinct_fill_and_outline() {
    let records = [LayerKind::Pins, LayerKind::PowerPins]
        .into_iter()
        .enumerate()
        .map(|(index, layer)| TileRecord {
            layer,
            object: None,
            coordinates: if index == 0 {
                [0, 0, 30, 30]
            } else {
                [40, 0, 70, 30]
            },
            value: RecordValue::LayerRectangle(42),
        })
        .collect();
    let scene = Scene::from_tile(key(), reply(tile(records))).unwrap();
    let output = paint_fixture(&scene, 1.0, &SceneVisibility::default());
    let strokes: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|item| match &item.shape {
            egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::MACRO => {
                Some(rect.stroke.width)
            }
            _ => None,
        })
        .collect();
    assert_eq!(strokes, [1.0, 1.5]);
    for alpha in [0.62, 0.28] {
        assert!(output.shapes.iter().any(|item| matches!(&item.shape,egui::Shape::Rect(rect) if rect.fill==crate::canvas::MACRO.gamma_multiply(alpha))));
    }
    assert!(output.shapes.iter().any(|item|matches!(&item.shape,egui::Shape::Mesh(mesh) if mesh.vertices.len()==4 && mesh.indices.len()==6)));
    output.drop_without_applying_deltas();
}

#[test]
fn pin_categories_accepted_other_kind_is_unclassified_without_relabelling() {
    let source = ObjectId {
        kind: ObjectKind::Port,
        raw: 0,
    };
    let scene = Scene::from_tile(
        key(),
        reply(tile(vec![TileRecord {
            layer: LayerKind::Pins,
            object: Some(source),
            coordinates: [0, 0, 40, 40],
            value: RecordValue::Rectangle,
        }])),
    )
    .unwrap();
    let mut visible = SceneVisibility::default();
    for (ports, cells) in [(true, false), (false, true), (false, false)] {
        visible.port_pins = ports;
        visible.cell_pins = cells;
        assert_eq!(
            scene.pick([10.0, 10.0], 0.0, &visible),
            (ports || cells).then_some(ObjectRef {
                key: key(),
                object: source
            })
        );
        let output = paint_fixture(&scene, 1.0, &visible);
        assert_eq!(output.shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.fill == crate::canvas::MACRO.gamma_multiply(0.62))).count(), usize::from(ports || cells));
        output.drop_without_applying_deltas();
    }
}

#[test]
fn pin_categories_hide_scene_and_same_key_overlay_selection_outlines() {
    use sc_view::response::{EndpointGeometry, JoinedNet, NetEndpoint, NetPage};
    let id = |kind| ObjectId { kind, raw: 0 };
    let cell = id(ObjectKind::Pin);
    let port = id(ObjectKind::Port);
    let io = id(ObjectKind::IoPin);
    let net = id(ObjectKind::Net);
    let geometry = |source, bounds| EndpointGeometry::Available {
        source,
        bounds,
        anchor: [0, 0],
        technology_layer: None,
    };
    let cell_geometry = geometry(cell, [0, 0, 40, 40]);
    let port_geometry = geometry(io, [60, 0, 100, 40]);
    let page = NetPage {
        net,
        joined: JoinedNet::Available { net },
        total_endpoints: 2,
        omitted_endpoints: 0,
        unavailable_geometry: 0,
        omitted_connections: 0,
        connections: vec![],
        endpoints: [(cell, cell_geometry), (port, port_geometry)]
            .into_iter()
            .map(|(object, geometry)| NetEndpoint {
                object,
                owner: object,
                name: "pin".into(),
                bit: None,
                net,
                geometry,
            })
            .collect(),
    };
    let source = [(cell, [0, 0, 40, 40]), (io, [60, 0, 100, 40])]
        .into_iter()
        .map(|(object, coordinates)| TileRecord {
            layer: LayerKind::Pins,
            object: Some(object),
            coordinates,
            value: RecordValue::Rectangle,
        })
        .collect();
    let scene = Scene::from_tile(key(), reply(tile(source))).unwrap();
    let empty = Scene::from_tile(key(), reply(tile(vec![]))).unwrap();
    let selected: Vec<_> = [cell, io, port, net]
        .map(|object| ObjectRef { key: key(), object })
        .into();
    for (ports, cells, master) in [
        (true, true, true),
        (false, true, true),
        (true, false, true),
        (false, false, true),
        (true, true, false),
    ] {
        let mut visible = SceneVisibility::default();
        visible.port_pins = ports;
        visible.cell_pins = cells;
        visible.set(LayerKind::Pins, master);
        visible.set(LayerKind::LogicalConnections, true);
        for (overlay, supplied, count) in [
            (None, &scene, usize::from(ports) + usize::from(cells)),
            (
                Some(crate::InspectionOverlay::Net {
                    key: key(),
                    page: &page,
                }),
                &empty,
                usize::from(ports) + usize::from(cells),
            ),
            (
                Some(crate::InspectionOverlay::Endpoint {
                    object: ObjectRef {
                        key: key(),
                        object: port,
                    },
                    geometry: port_geometry,
                }),
                &empty,
                usize::from(ports),
            ),
        ] {
            let (outlines, painted) = pin_painted_rects(supplied, &selected, &visible, overlay);
            let expected = if master { count } else { 0 };
            assert_eq!(
                outlines.len(),
                expected,
                "selected: {ports}/{cells}/{master}"
            );
            assert_eq!(painted.len(), expected, "painted: {ports}/{cells}/{master}");
            if expected == 1 && !ports {
                assert!(
                    outlines[0].center().x < 70.0,
                    "only the cell outline remains"
                );
            }
        }
    }
}

fn pin_painted_rects(
    scene: &Scene,
    selected: &[ObjectRef],
    visible: &SceneVisibility,
    overlay: Option<crate::InspectionOverlay<'_>>,
) -> (Vec<egui::Rect>, Vec<egui::Rect>) {
    let ctx = crate::style::test_tokens::context();
    let mut viewport = Viewport::physical();
    viewport.pan(egui::vec2(20.0, 180.0));
    let output = ctx.run_ui(egui::RawInput::default(), |ui| {
        crate::draw_scene_with_overlay(
            ui,
            scene,
            &mut viewport,
            selected,
            visible,
            crate::CanvasTool::Select,
            overlay,
        );
    });
    let mut outlines = vec![];
    let mut painted = vec![];
    for shape in &output.shapes {
        if let egui::Shape::Rect(rect) = &shape.shape {
            if rect.stroke.color == crate::canvas::SELECTED {
                outlines.push(rect.rect);
            }
            if rect.fill == crate::canvas::MACRO.gamma_multiply(0.62)
                || rect.stroke.color == crate::canvas::MACRO
            {
                // Scene access geometry has a fill and an outline; overlays have
                // an outline alone. Check each painted source footprint once.
                // Either stray primitive for a hidden pin still enters this set.
                if !painted.contains(&rect.rect) {
                    painted.push(rect.rect);
                }
            }
        }
    }
    output.drop_without_applying_deltas();
    (outlines, painted)
}

fn paint_fixture_with_context(
    ctx: &egui::Context,
    scene: &Scene,
    scale: f64,
    visibility: &SceneVisibility,
) -> egui::FullOutput {
    paint_fixture_with_selection(ctx, scene, scale, visibility, &[])
}

fn paint_fixture_with_selection(
    ctx: &egui::Context,
    scene: &Scene,
    scale: f64,
    visibility: &SceneVisibility,
    selected: &[ObjectRef],
) -> egui::FullOutput {
    let mut viewport = Viewport::physical();
    viewport.pan(egui::vec2(20.0, 180.0));
    viewport.zoom_at(scale, egui::pos2(20.0, 180.0));
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 400.0),
            )),
            ..Default::default()
        },
        |ui| {
            crate::draw_scene(
                ui,
                scene,
                &mut viewport,
                selected,
                visibility,
                crate::CanvasTool::Select,
            );
        },
    );
    output.textures_delta.clear();
    output
}

#[test]
fn source20_rows_cover_die_strokes_until_rows_are_hidden() {
    let die = TileRecord {
        layer: LayerKind::Die,
        object: None,
        coordinates: [0, 0, 29_900, 10_880],
        value: RecordValue::Rectangle,
    };
    let mut records = vec![die];
    for (raw, y) in [0, 2720, 5440, 8160].into_iter().enumerate() {
        records.push(TileRecord {
            layer: LayerKind::Rows,
            object: Some(ObjectId {
                kind: ObjectKind::Row,
                raw: u32::try_from(raw).unwrap(),
            }),
            coordinates: [0, y, 29_900, y + 2720],
            value: RecordValue::Rectangle,
        });
    }
    let scene = Scene::from_tile(key(), reply(tile(records))).unwrap();
    let mut visibility = SceneVisibility::default();
    let output = paint_fixture(&scene, 0.01, &visibility);
    let outlines = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect)
                if [crate::canvas::DIE, crate::canvas::ROW].contains(&rect.stroke.color) =>
            {
                Some(rect)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(outlines.len(), 5);
    assert_eq!(outlines[0].stroke.color, crate::canvas::DIE);
    let die = outlines[0].rect;
    for row in &outlines[1..] {
        assert_eq!(row.stroke.color, crate::canvas::ROW);
        assert_eq!(row.stroke.width, 1.0);
        assert_eq!(row.stroke_kind, egui::StrokeKind::Inside);
        assert_eq!(row.rect.left(), die.left());
        assert_eq!(row.rect.right(), die.right());
    }
    assert_eq!(outlines[1].rect.bottom(), die.bottom());
    assert_eq!(outlines[4].rect.top(), die.top());
    for pair in outlines[1..].windows(2) {
        assert_eq!(pair[0].rect.top(), pair[1].rect.bottom());
    }
    visibility.set(LayerKind::Rows, false);
    let hidden = paint_fixture(&scene, 0.01, &visibility);
    assert!(!hidden.shapes.iter().any(|shape|matches!(&shape.shape,egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::ROW)));
    assert!(hidden.shapes.iter().any(|shape|matches!(&shape.shape,egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::DIE && rect.rect == die)));
}

#[test]
fn supplied_rows_paint_by_default_under_instances_and_toggle_picking() {
    let mut row = record(Some(3), [0, 0, 100, 40]);
    row.layer = LayerKind::Rows;
    let scene = Scene::from_tile(
        key(),
        reply(tile(vec![row, record(Some(0), [20, 10, 40, 30])])),
    )
    .unwrap();
    let mut visibility = SceneVisibility::default();
    assert_eq!(
        LayerKind::ALL.map(|layer| visibility.show(layer)),
        [
            true, true, true, true, true, true, false, true, false, true, true, true, true
        ]
    );
    let painted = paint_fixture(&scene, 1.0, &visibility);
    let strokes: Vec<_> = painted
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.stroke.width > 0.0 => Some(rect.stroke.color),
            _ => None,
        })
        .collect();
    assert_eq!(strokes, vec![crate::canvas::ROW, crate::canvas::CELL]);
    assert_eq!(
        scene.pick([10.0, 10.0], 0.0, &visibility).unwrap().object,
        object(3)
    );
    assert_eq!(
        scene.pick([30.0, 20.0], 0.0, &visibility).unwrap().object,
        object(0)
    );
    visibility.set(LayerKind::Rows, false);
    assert_eq!(scene.pick([10.0, 10.0], 0.0, &visibility), None);
    let hidden = paint_fixture(&scene, 1.0, &visibility);
    assert!(!hidden.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::ROW)));
    let absent =
        Scene::from_tile(key(), reply(tile(vec![record(Some(0), [20, 10, 40, 30])]))).unwrap();
    assert!(!paint_fixture(&absent, 1.0, &SceneVisibility::default()).shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::ROW)));
}

#[test]
fn real_labels_grow_in_three_projected_height_bands() {
    for (height, scale, expected) in [
        (100, 0.199, 12.0),
        (100, 0.2, 13.0),
        (100, 0.279, 13.0),
        (100, 0.28, 15.0),
        (30, 1.0, 15.0),
        (30, 3.0, 15.0),
    ] {
        let scene = label_scene("cell0", [0, 0, 500, height]);
        let output = paint_fixture(&scene, scale, &SceneVisibility::default());
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 1, "height {height} scale {scale}");
        assert_eq!(texts[0].galley.job.text, "cell0");
        assert_eq!(
            texts[0].galley.job.sections[0].format.font_id.size, expected,
            "height {height} scale {scale}"
        );
    }
}

fn label_scene(name: &str, bounds: [i32; 4]) -> Scene {
    let mut label = record(Some(0), bounds);
    label.layer = LayerKind::Labels;
    label.value = RecordValue::Label(0);
    let mut source = tile(vec![label]);
    source
        .label_pool
        .extend_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
    source.label_pool.extend_from_slice(name.as_bytes());
    Scene::from_tile(key(), reply(source)).unwrap()
}

#[test]
fn real_labels_reject_tall_font_metrics_at_band_boundaries() {
    for (height, size) in [(19, 12.0), (20, 13.0), (27, 13.0), (28, 15.0)] {
        let ctx = crate::style::test_tokens::context();
        let mut fonts = egui::FontDefinitions::default();
        for data in fonts.font_data.values_mut() {
            std::sync::Arc::make_mut(data).tweak.scale *= 3.0;
        }
        ctx.set_fonts(fonts);
        let measured = ctx.run_ui(egui::RawInput::default(), |ui| {
            let galley = ui.painter().layout_no_wrap(
                "cell0".into(),
                egui::FontId::proportional(size),
                egui::Color32::WHITE,
            );
            assert!(galley.size().y > f32::from(u16::try_from(height).unwrap()));
        });
        measured.drop_without_applying_deltas();
        let scene = label_scene("cell0", [0, 0, 300, height]);
        let output = paint_fixture_with_context(&ctx, &scene, 1.0, &SceneVisibility::default());
        assert!(
            !output
                .shapes
                .iter()
                .any(|shape| matches!(shape.shape, egui::Shape::Text(_))),
            "height {height} size {size}"
        );
    }
}

#[test]
fn real_labels_select_font_before_canvas_clip_and_keep_source_center() {
    let scene = label_scene("cell0", [0, 165, 100, 195]);
    let output = paint_fixture(&scene, 1.0, &SceneVisibility::default());
    let texts: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((shape.clip_rect, text)),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 1);
    let (clip, text) = texts[0];
    assert_eq!(clip.height(), 15.0);
    assert_eq!(text.galley.job.sections[0].format.font_id.size, 15.0);
    assert_eq!(text.pos + text.galley.size() * 0.5, egui::pos2(70.0, 0.0));
    assert!(!clip.contains_rect(text.galley.rect.translate(text.pos.to_vec2())));
}

#[test]
fn real_labels_reveal_more_source_at_capped_font_and_exact_width() {
    let name = "design/cluster/instance_abcdefghij";
    let ctx = crate::style::test_tokens::context();
    let mut widths = Vec::new();
    let output = ctx.run_ui(egui::RawInput::default(), |ui| {
        for text in ["…ij", "…instance_abcdefghij", name] {
            let measured = ui.painter().layout_no_wrap(
                text.into(),
                egui::FontId::proportional(15.0),
                egui::Color32::WHITE,
            );
            widths.push(
                (0_u16..1000)
                    .find(|width| f32::from(*width) >= measured.size().x + 6.0)
                    .unwrap(),
            );
        }
    });
    output.drop_without_applying_deltas();
    let mut previous = 0;
    for (index, width) in widths.into_iter().enumerate() {
        let scene = label_scene(name, [0, 0, i32::from(width), 30]);
        let output = paint_fixture(&scene, 1.0, &SceneVisibility::default());
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((shape.clip_rect, text)),
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 1);
        let (clip, text) = texts[0];
        let rendered = &text.galley.job.text;
        assert_eq!(text.galley.job.sections[0].format.font_id.size, 15.0);
        assert!(name.ends_with(rendered.trim_start_matches('…')));
        assert!(rendered.len() > previous, "{rendered}");
        previous = rendered.len();
        assert!(text.galley.size().x <= f32::from(width) - 4.0);
        assert!(text.galley.size().y <= 30.0);
        assert!(clip.contains_rect(text.galley.rect.translate(text.pos.to_vec2())));
        if index == 2 {
            assert_eq!(rendered, name);
        } else {
            assert!(rendered.starts_with('…'));
        }
    }
}

#[test]
fn empty_selection_keeps_base_inspection_overlay_and_active_marquee() {
    use egui::{Event, Modifiers, PointerButton};
    let scene =
        Scene::from_tile(key(), reply(tile(vec![record(Some(7), [20, 20, 40, 40])]))).unwrap();
    let endpoint = ObjectRef {
        key: key(),
        object: ObjectId {
            kind: ObjectKind::Pin,
            raw: 8,
        },
    };
    let overlay = crate::InspectionOverlay::Endpoint {
        object: endpoint,
        geometry: sc_view::response::EndpointGeometry::Available {
            source: endpoint.object,
            bounds: [60, 20, 80, 40],
            anchor: [60, 20],
            technology_layer: None,
        },
    };
    let ctx = crate::style::test_tokens::context();
    let mut viewport = Viewport::physical();
    viewport.pan(egui::vec2(20.0, 180.0));
    let mut frame = |events, selected: &[ObjectRef]| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 400.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                crate::draw_scene_with_overlay(
                    ui,
                    &scene,
                    &mut viewport,
                    selected,
                    &SceneVisibility::default(),
                    crate::CanvasTool::Select,
                    Some(overlay),
                );
            },
        );
        output.textures_delta.clear();
        output
    };
    let body = egui::Rect::from_min_max(egui::pos2(40.0, 140.0), egui::pos2(60.0, 160.0));
    let inspection =
        egui::Rect::from_min_max(egui::pos2(80.0, 140.0), egui::pos2(100.0, 160.0)).expand(2.0);
    for selected in [
        &[][..],
        &[ObjectRef {
            key: key(),
            object: object(7),
        }][..],
    ] {
        let output = frame(vec![], selected);
        let strokes: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.stroke.width > 0.0 => {
                    Some((rect.rect, rect.stroke))
                }
                _ => None,
            })
            .collect();
        let mut expected = vec![(body, egui::Stroke::new(1.0, crate::canvas::CELL))];
        if !selected.is_empty() {
            expected.push((
                body.expand(3.0),
                egui::Stroke::new(2.0, crate::canvas::SELECTED),
            ));
        }
        expected.push((inspection, egui::Stroke::new(1.5, crate::canvas::MACRO)));
        assert_eq!(strokes, expected);
    }
    let start = egui::pos2(30.0, 130.0);
    let end = egui::pos2(110.0, 170.0);
    frame(
        vec![
            Event::PointerMoved(start),
            Event::PointerButton {
                pos: start,
                pressed: true,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            },
        ],
        &[],
    )
    .drop_without_applying_deltas();
    let output = frame(vec![Event::PointerMoved(end)], &[]);
    assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Rect(rect) if rect.rect == egui::Rect::from_two_pos(start, end)
        && rect.stroke == egui::Stroke::new(1.5, crate::canvas::SELECTED))));
    assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Rect(rect) if rect.rect == inspection
        && rect.stroke.color == crate::canvas::MACRO)));
}

#[test]
fn actual_label_paint_expands_same_scene_at_capped_font() {
    let name = "design/cluster/instance_abcdefghij";
    let scene = label_scene(name, [0, 0, 90, 30]);
    let ctx = crate::style::test_tokens::context();
    let mut previous = String::new();
    for (scale, narrow) in [(1.0, true), (3.0, false)] {
        let output = paint_fixture_with_context(&ctx, &scene, scale, &SceneVisibility::default());
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((shape.clip_rect, text)),
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 1);
        let (clip, text) = texts[0];
        assert_eq!(text.galley.job.sections[0].format.font_id.size, 15.0);
        let painted = &text.galley.job.text;
        assert!(clip.contains_rect(text.galley.mesh_bounds.translate(text.pos.to_vec2())));
        if narrow {
            assert!(painted.starts_with('…'));
            assert!(name.ends_with(painted.trim_start_matches('…')));
            previous.clone_from(painted);
        } else {
            assert_eq!(painted, name);
            assert!(painted.len() > previous.len());
        }
    }
}

#[test]
fn real_labels_omit_hidden_missing_offscreen_and_unreadable_galleys() {
    for bounds in [
        [0, 0, 100, 11],
        [0, 0, 11, 100],
        [1000, 1000, 1100, 1030],
        [0, 0, 100, 12],
        [0, 0, 12, 30],
    ] {
        let scene = label_scene("cell0", bounds);
        let output = paint_fixture(&scene, 1.0, &SceneVisibility::default());
        assert!(
            !output
                .shapes
                .iter()
                .any(|shape| matches!(shape.shape, egui::Shape::Text(_))),
            "{bounds:?}"
        );
    }
    let scene = label_scene("cell0", [0, 0, 100, 30]);
    let mut hidden = SceneVisibility::default();
    hidden.set(LayerKind::Labels, false);
    let output = paint_fixture(&scene, 1.0, &hidden);
    assert!(
        !output
            .shapes
            .iter()
            .any(|shape| matches!(shape.shape, egui::Shape::Text(_)))
    );
    let scene =
        Scene::from_tile(key(), reply(tile(vec![record(Some(0), [0, 0, 100, 30])]))).unwrap();
    let output = paint_fixture(&scene, 1.0, &SceneVisibility::default());
    assert!(
        !output
            .shapes
            .iter()
            .any(|shape| matches!(shape.shape, egui::Shape::Text(_)))
    );
}

#[test]
fn real_labels_fit_actual_glyph_width_and_keep_suffix_within_cell() {
    for (name, width, full_at_one) in [
        ("iiiiiiiiiiiiiiii", 75, true),
        ("WWWWWWWWWWWWWWWW", 120, false),
        ("hierarchy/μικρό/終点", 80, false),
        ("hierarchy/office/e\u{301}/終点", 80, false),
        ("long/instance", 20, false),
    ] {
        let mut label = record(Some(0), [0, 0, width, 30]);
        label.layer = LayerKind::Labels;
        label.value = RecordValue::Label(0);
        let mut offscreen = label.clone();
        offscreen.coordinates = [1000, 1000, 1100, 1030];
        let mut tiny = label.clone();
        tiny.coordinates = [100, 0, 101, 1];
        let mut source = tile(vec![label, offscreen, tiny]);
        source
            .label_pool
            .extend_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
        source.label_pool.extend_from_slice(name.as_bytes());
        let scene = Scene::from_tile(key(), reply(source)).unwrap();
        for (scale, zoomed) in [(1.0, false), (3.0, true)] {
            let output = paint_fixture(&scene, scale, &SceneVisibility::default());
            let texts: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some((shape.clip_rect, text)),
                    _ => None,
                })
                .collect();
            assert_eq!(texts.len(), 1, "{name} scale {scale}");
            let (clip, text) = texts[0];
            let painted: String = text
                .galley
                .rows
                .iter()
                .flat_map(|row| row.glyphs.iter().map(|glyph| glyph.chr))
                .collect();
            if full_at_one || (zoomed && width > 20) {
                assert_eq!(painted, name, "scale {scale}");
            } else {
                assert!(painted.starts_with('…'), "{painted}");
                assert!(name.ends_with(painted.trim_start_matches('…')), "{painted}");
            }
            let bounds = text.galley.rect.translate(text.pos.to_vec2());
            assert!(
                clip.contains_rect(bounds),
                "{name}: {bounds:?} outside {clip:?}"
            );
            assert!(
                clip.contains_rect(text.galley.mesh_bounds.translate(text.pos.to_vec2())),
                "glyph paint exceeds cell for {name}"
            );
        }
    }
}

fn measurement_rank(samples: &[std::time::Duration], percent: usize) -> std::time::Duration {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    sorted[(percent * sorted.len()).div_ceil(100) - 1]
}

#[test]
fn measurement_rank_uses_nearest_rank_for_odd_samples() {
    let samples = [9, 1, 5, 2, 8].map(std::time::Duration::from_nanos);
    assert_eq!(
        measurement_rank(&samples, 50),
        std::time::Duration::from_nanos(5)
    );
    assert_eq!(
        measurement_rank(&samples, 95),
        std::time::Duration::from_nanos(9)
    );
}

#[test]
#[ignore = "focused label-paint measurement, run explicitly with output"]
#[allow(
    clippy::disallowed_methods,
    reason = "explicit renderer-only timing measurement, never a result or threshold"
)]
fn measure_visible_label_paint_cold_and_warm() {
    fn warm_samples(
        ctx: &egui::Context,
        mut paint: impl FnMut() -> egui::FullOutput,
    ) -> (Vec<std::time::Duration>, Vec<std::time::Duration>) {
        let mut construction = Vec::with_capacity(20);
        let mut tessellation = Vec::with_capacity(20);
        for _ in 0..20 {
            let start = std::time::Instant::now();
            let mut output = paint();
            construction.push(start.elapsed());
            let start = std::time::Instant::now();
            let primitives =
                ctx.tessellate(std::mem::take(&mut output.shapes), output.pixels_per_point);
            tessellation.push(start.elapsed());
            drop(primitives);
            output.drop_without_applying_deltas();
        }
        assert_eq!(construction.len(), 20);
        assert_eq!(tessellation.len(), 20);
        (construction, tessellation)
    }
    fn report(name: &str, samples: &[std::time::Duration]) {
        eprintln!(
            "{name}: samples={samples:?}; p50={:?}; p95={:?}",
            measurement_rank(samples, 50),
            measurement_rank(samples, 95)
        );
    }
    // Instant reads and vector pushes are included in the manual control's overhead.
    let mut source = tile(Vec::new());
    for index in 0..768 {
        let x = (index % 32) * 18;
        let y = (index / 32) * 14 - 160;
        let name = format!("design/cluster_{index}/inst_{index}");
        let offset = u32::try_from(source.label_pool.len()).unwrap();
        source
            .label_pool
            .extend_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
        source.label_pool.extend_from_slice(name.as_bytes());
        let mut label = record(Some(u32::try_from(index).unwrap()), [x, y, x + 18, y + 14]);
        label.layer = LayerKind::Labels;
        label.value = RecordValue::Label(offset);
        source.records.push(label);
    }
    let scene = Scene::from_tile(key(), reply(source)).unwrap();
    let ctx = crate::style::test_tokens::context();
    let visible = SceneVisibility::default();
    let started = std::time::Instant::now();
    let output = paint_fixture_with_context(&ctx, &scene, 1.0, &visible);
    let cold = started.elapsed();
    let count = output
        .shapes
        .iter()
        .filter(|shape| matches!(shape.shape, egui::Shape::Text(_)))
        .count();
    assert_eq!(count, 768);
    output.drop_without_applying_deltas();
    let (construction, tessellation) = warm_samples(&ctx, || {
        paint_fixture_with_context(&ctx, &scene, 1.0, &visible)
    });
    eprintln!("visible_labels={count}; cell=18x14; font=12; cold_construction={cold:?}");
    report("CPU UI construction", &construction);
    report("CPU tessellation", &tessellation);
    let records = (0..65_536)
        .map(|index| {
            let x = (index % 256) * 2;
            let y = (index / 256) - 100;
            record(Some(u32::try_from(index).unwrap()), [x, y, x + 2, y + 1])
        })
        .collect();
    let scene = Scene::from_tile(key(), reply(tile(records))).unwrap();
    let one = [ObjectRef {
        key: key(),
        object: object(0),
    }];
    for selected in [&[][..], &one[..]] {
        let ctx = crate::style::test_tokens::context();
        let started = std::time::Instant::now();
        let output = paint_fixture_with_selection(&ctx, &scene, 1.0, &visible, selected);
        let cold = started.elapsed();
        let count = output.shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::CELL)).count();
        assert_eq!(count, 65_536);
        assert_eq!(output.shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::SELECTED)).count(), selected.len());
        output.drop_without_applying_deltas();
        let (construction, tessellation) = warm_samples(&ctx, || {
            paint_fixture_with_selection(&ctx, &scene, 1.0, &visible, selected)
        });
        eprintln!(
            "visible_geometry={count}; selected={}; cell=2x1; cold_construction={cold:?}",
            selected.len()
        );
        report("CPU UI construction", &construction);
        report("CPU tessellation", &tessellation);
    }
}

#[test]
fn real_canvas_marquee_and_empty_click_return_scoped_selection() {
    use egui::{Event, Modifiers, PointerButton};
    let scene = Scene::from_tile(
        key(),
        reply(tile(vec![record(Some(0), [100, 100, 200, 200])])),
    )
    .unwrap();
    let ctx = crate::style::test_tokens::context();
    let mut viewport = Viewport::physical();
    // Pan so world [100,100] maps to screen [100,200].
    viewport.pan(egui::vec2(0.0, 300.0));
    let mut frame = |events| {
        let mut response = None;
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 400.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                response = Some(crate::draw_scene(
                    ui,
                    &scene,
                    &mut viewport,
                    &[],
                    &SceneVisibility::default(),
                    crate::CanvasTool::Select,
                ));
            },
        );
        output.drop_without_applying_deltas();
        response.unwrap()
    };
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    frame(vec![]);
    let start = egui::pos2(90.0, 90.0);
    let end = egui::pos2(210.0, 210.0);
    frame(vec![Event::PointerMoved(start), button(start, true)]);
    frame(vec![Event::PointerMoved(end)]);
    let result = frame(vec![button(end, false)]);
    assert_eq!(
        result.picked_many,
        Some(vec![ObjectRef {
            key: key(),
            object: object(0)
        }])
    );
    let empty = egui::pos2(350.0, 320.0);
    frame(vec![Event::PointerMoved(empty), button(empty, true)]);
    let result = frame(vec![button(empty, false)]);
    assert!(result.clear_selection);
    assert_eq!(result.picked, None);
}

fn cell_pin_overlap(label: bool) -> Scene {
    let mut pin = record(Some(7), [15, 15, 20, 20]);
    pin.layer = LayerKind::Pins;
    pin.object.as_mut().unwrap().kind = ObjectKind::Pin;
    let mut source = tile(vec![record(Some(0), [10, 10, 30, 30]), pin]);
    if label {
        let mut label = record(Some(0), [10, 10, 30, 30]);
        label.layer = LayerKind::Labels;
        label.value = RecordValue::Label(0);
        source.records.push(label);
        source.label_pool = vec![1, 0, b'a'];
    }
    Scene::from_tile(key(), reply(source)).unwrap()
}

#[test]
fn cell_pin_overlap_without_labels_prefers_cell() {
    assert_eq!(
        cell_pin_overlap(false).pick([17.0, 17.0], 0.0, &SceneVisibility::default()),
        Some(ObjectRef {
            key: key(),
            object: object(0)
        })
    );
}

#[test]
fn cell_pin_overlap_with_visible_or_hidden_labels_prefers_cell() {
    let scene = cell_pin_overlap(true);
    for labels in [true, false] {
        let mut visible = SceneVisibility::default();
        visible.set(LayerKind::Labels, labels);
        assert_eq!(
            scene.pick([17.0, 17.0], 0.0, &visible),
            Some(ObjectRef {
                key: key(),
                object: object(0)
            }),
            "labels={labels}"
        );
    }
}

#[test]
fn cell_pin_overlap_visibility_and_marquee_keep_physical_identities() {
    let scene = cell_pin_overlap(true);
    let cell = ObjectRef {
        key: key(),
        object: object(0),
    };
    let pin = ObjectRef {
        key: key(),
        object: ObjectId {
            kind: ObjectKind::Pin,
            raw: 7,
        },
    };
    let area = Rect {
        x: 16.0,
        y: 16.0,
        width: 2.0,
        height: 2.0,
    };
    let mut visible = SceneVisibility::default();
    assert_eq!(scene.pick_many(area, &visible), vec![cell]);
    visible.set(LayerKind::Instances, false);
    assert_eq!(scene.pick([17.0, 17.0], 0.0, &visible), Some(pin));
    assert_eq!(scene.pick_many(area, &visible), []);
    visible.set(LayerKind::Pins, false);
    assert_eq!(scene.pick([17.0, 17.0], 0.0, &visible), None);
    assert_eq!(scene.pick_many(area, &visible), []);
}

#[test]
fn cell_pin_overlap_preference_has_exact_layer_value_and_kind_guards() {
    let base = cell_pin_overlap(false);
    for (layer, value, kind, expected) in [
        (
            LayerKind::Pins,
            RecordValue::Rectangle,
            ObjectKind::Pin,
            object(0),
        ),
        (
            LayerKind::Pins,
            RecordValue::Rectangle,
            ObjectKind::IoPin,
            ObjectId {
                kind: ObjectKind::IoPin,
                raw: 7,
            },
        ),
        (
            LayerKind::Pins,
            RecordValue::Rectangle,
            ObjectKind::Instance,
            object(7),
        ),
        (
            LayerKind::Blockages,
            RecordValue::Rectangle,
            ObjectKind::Pin,
            ObjectId {
                kind: ObjectKind::Pin,
                raw: 7,
            },
        ),
        (
            LayerKind::LogicalConnections,
            RecordValue::LogicalSegment,
            ObjectKind::Pin,
            ObjectId {
                kind: ObjectKind::Pin,
                raw: 7,
            },
        ),
        (
            LayerKind::LogicalConnections,
            RecordValue::LogicalSegment,
            ObjectKind::Net,
            ObjectId {
                kind: ObjectKind::Net,
                raw: 7,
            },
        ),
    ] {
        let mut records = base.records().to_vec();
        records[1].layer = layer;
        records[1].value = value.clone();
        records[1].object = Some(ObjectId { kind, raw: 7 });
        let scene = Scene::from_tile(key(), reply(tile(records))).unwrap();
        let mut visible = SceneVisibility::default();
        visible.set(LayerKind::LogicalConnections, true);
        assert_eq!(
            scene.pick([17.0, 17.0], 1.0, &visible),
            Some(ObjectRef {
                key: key(),
                object: expected
            }),
            "{layer:?}/{value:?}/{kind:?}"
        );
    }
    // A Pin on Instances is not a cell, and a cell identity on another
    // rectangle layer is not candidate cell geometry.
    for (layer, kind) in [
        (LayerKind::Instances, ObjectKind::Pin),
        (LayerKind::Rows, ObjectKind::Instance),
    ] {
        let mut records = base.records().to_vec();
        records[0].layer = layer;
        records[0].object.as_mut().unwrap().kind = kind;
        let scene = Scene::from_tile(key(), reply(tile(records))).unwrap();
        assert_eq!(
            scene.pick([17.0, 17.0], 0.0, &SceneVisibility::default()),
            Some(ObjectRef {
                key: key(),
                object: ObjectId {
                    kind: ObjectKind::Pin,
                    raw: 7
                }
            })
        );
    }
}

#[test]
fn cell_pin_overlap_keeps_topmost_cell_and_independent_pin() {
    let base = cell_pin_overlap(false);
    let mut records = base.records().to_vec();
    records.push(record(Some(9), [12, 12, 28, 28]));
    // Later non-containing cells cannot replace the geometric winner.
    records.push(record(Some(10), [25, 25, 35, 35]));
    records[1].coordinates = [15, 15, 50, 50];
    let scene = Scene::from_tile(key(), reply(tile(records))).unwrap();
    assert_eq!(
        scene.pick([17.0, 17.0], 0.0, &SceneVisibility::default()),
        Some(ObjectRef {
            key: key(),
            object: object(9)
        })
    );
    assert_eq!(
        scene.pick([45.0, 45.0], 0.0, &SceneVisibility::default()),
        Some(ObjectRef {
            key: key(),
            object: ObjectId {
                kind: ObjectKind::Pin,
                raw: 7
            }
        })
    );
}

#[test]
fn cell_pin_overlap_raw_canvas_click_prefers_cell() {
    use egui::{Event, Modifiers, PointerButton};
    for (label, labels_visible) in [(false, true), (true, true), (true, false)] {
        let scene = cell_pin_overlap(label);
        let ctx = crate::style::test_tokens::context();
        let mut viewport = Viewport::physical();
        viewport.pan(egui::vec2(100.0, 200.0));
        let mut visible = SceneVisibility::default();
        visible.set(LayerKind::Labels, labels_visible);
        let mut frame = |events| {
            let mut response = None;
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(500.0, 400.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    response = Some(crate::draw_scene(
                        ui,
                        &scene,
                        &mut viewport,
                        &[],
                        &visible,
                        crate::CanvasTool::Select,
                    ));
                },
            );
            output.drop_without_applying_deltas();
            response.unwrap()
        };
        // Fixed world [17,17], projected without consulting the picker.
        let pos = egui::pos2(117.0, 183.0);
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        frame(vec![]);
        frame(vec![Event::PointerMoved(pos), button(true)]);
        let response = frame(vec![button(false)]);
        assert_eq!(
            response.picked,
            Some(ObjectRef {
                key: key(),
                object: object(0)
            }),
            "label={label}, visible={labels_visible}"
        );
        assert!(!response.clear_selection);
        assert_eq!(response.picked_many, None);
    }
}

// Mixed physical geometry stays visible throughout these selection regressions.
fn marquee_cells_fixture() -> Scene {
    let typed = |kind, raw, layer, coordinates| TileRecord {
        layer,
        object: Some(ObjectId { kind, raw }),
        coordinates,
        value: RecordValue::Rectangle,
    };
    Scene::from_tile(
        key(),
        reply(tile(vec![
            typed(ObjectKind::Row, 0, LayerKind::Rows, [0, 0, 100, 40]),
            record(Some(0), [20, 10, 40, 30]),
            record(Some(1), [60, 10, 80, 30]),
            record(Some(0), [20, 10, 40, 30]),
            typed(ObjectKind::Pin, 0, LayerKind::Pins, [25, 15, 55, 25]),
            typed(
                ObjectKind::Blockage,
                0,
                LayerKind::Blockages,
                [25, 15, 55, 25],
            ),
            record(None, [25, 15, 55, 25]),
        ])),
    )
    .unwrap()
}

#[test]
fn cell_marquee_requires_visible_exact_instance_bodies() {
    let scene = marquee_cells_fixture();
    let cell = ObjectRef {
        key: key(),
        object: object(0),
    };
    let area = |x, width| Rect {
        x,
        y: 15.0,
        width,
        height: 10.0,
    };
    let mut visible = SceneVisibility::default();
    assert_eq!(scene.pick_many(area(25.0, 10.0), &visible), vec![cell]);
    assert_eq!(scene.pick_many(area(38.0, 4.0), &visible), vec![cell]);
    assert_eq!(scene.pick_many(area(40.0, 5.0), &visible), []);
    assert_eq!(scene.pick_many(area(45.0, 10.0), &visible), []);
    visible.set(LayerKind::Instances, false);
    assert_eq!(scene.pick_many(area(25.0, 10.0), &visible), []);
    for (layer, value, kind) in [
        (
            LayerKind::Pins,
            RecordValue::Rectangle,
            ObjectKind::Instance,
        ),
        (
            LayerKind::Instances,
            RecordValue::Rectangle,
            ObjectKind::Pin,
        ),
        (
            LayerKind::LogicalConnections,
            RecordValue::LogicalSegment,
            ObjectKind::Instance,
        ),
    ] {
        let mut candidate = record(Some(0), [20, 10, 40, 30]);
        candidate.layer = layer;
        candidate.value = value.clone();
        candidate.object.as_mut().unwrap().kind = kind;
        let scene = Scene::from_tile(key(), reply(tile(vec![candidate]))).unwrap();
        let mut visible = SceneVisibility::default();
        visible.set(LayerKind::LogicalConnections, true);
        assert_eq!(
            scene.pick_many(area(25.0, 10.0), &visible),
            [],
            "{layer:?} {value:?} {kind:?}"
        );
    }
    // A non-rectangle Instances record cannot enter a valid Scene.
    let mut invalid = record(Some(0), [20, 10, 40, 30]);
    invalid.value = RecordValue::LogicalSegment;
    assert_eq!(
        Scene::from_tile(key(), reply(tile(vec![invalid]))).unwrap_err(),
        crate::SceneError::InvalidRecord {
            index: 0,
            reason: crate::RecordError::LayerValueMismatch,
        }
    );
}

#[test]
fn cell_marquee_actual_egui_excludes_rows_pins_blockages_and_overlay() {
    use egui::{Event, Modifiers, PointerButton};
    let scene = marquee_cells_fixture();
    let cell = ObjectRef {
        key: key(),
        object: object(0),
    };
    let overlay = crate::InspectionOverlay::Endpoint {
        object: ObjectRef {
            key: key(),
            object: ObjectId {
                kind: ObjectKind::Pin,
                raw: 9,
            },
        },
        geometry: sc_view::response::EndpointGeometry::Available {
            source: ObjectId {
                kind: ObjectKind::Pin,
                raw: 9,
            },
            bounds: [25, 15, 55, 25],
            anchor: [25, 15],
            technology_layer: None,
        },
    };
    for modifiers in [
        Modifiers::NONE,
        Modifiers::SHIFT,
        Modifiers::CTRL,
        Modifiers::COMMAND,
    ] {
        for (left, right, hidden, expected) in [
            (25.0, 35.0, false, vec![cell]),
            (38.0, 42.0, false, vec![cell]),
            (45.0, 55.0, false, vec![]),
            (5.0, 15.0, false, vec![]),
            (25.0, 35.0, true, vec![]),
        ] {
            for reversed in [false, true] {
                let ctx = crate::style::test_tokens::context();
                let mut viewport = Viewport::physical();
                viewport.pan(egui::vec2(0.0, 300.0));
                let mut visible = SceneVisibility::default();
                visible.set(LayerKind::Instances, !hidden);
                let mut frame = |events| {
                    let mut response = None;
                    let output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(500.0, 400.0),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ui| {
                            response = Some(crate::draw_scene_with_overlay(
                                ui,
                                &scene,
                                &mut viewport,
                                &[cell],
                                &visible,
                                crate::CanvasTool::Select,
                                Some(overlay),
                            ));
                        },
                    );
                    output.drop_without_applying_deltas();
                    response.unwrap()
                };
                // Independent physical projection: scale 1, positive world Y up, pan Y 300.
                let mut start = egui::pos2(left, 285.0);
                let mut end = egui::pos2(right, 275.0);
                if reversed {
                    std::mem::swap(&mut start, &mut end);
                }
                let button = |pos, pressed| Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers,
                };
                frame(vec![]);
                frame(vec![Event::PointerMoved(start), button(start, true)]);
                frame(vec![Event::PointerMoved(end)]);
                let result = frame(vec![button(end, false)]);
                assert_eq!(
                    result.picked_many,
                    Some(expected.clone()),
                    "left={left} right={right} hidden={hidden} reversed={reversed} modifiers={modifiers:?}"
                );
                assert_eq!(result.picked, None);
                assert_eq!(result.clear_selection, expected.is_empty());
            }
        }
    }
}

#[test]
fn technology_visibility_filters_picking_and_resets_for_new_view() {
    let mut route = record(Some(7), [0, 0, 20, 20]);
    route.layer = LayerKind::Routes;
    route.value = RecordValue::LayerRectangle(42);
    let scene = Scene::from_tile(key(), reply(tile(vec![route]))).unwrap();
    let mut visible = SceneVisibility::default();
    visible.test_technology_catalog(scene.key(), scene.metadata_handle().clone());
    assert!(
        !visible.show_technology(43),
        "unknown technology cannot be shown"
    );
    assert!(scene.pick([10.0, 10.0], 0.0, &visible).is_some());
    let has_color = |output: &egui::FullOutput| {
        output.shapes.iter().any(|item| {
        matches!(&item.shape, egui::Shape::Rect(rect) if rect.stroke.color == crate::canvas::MACRO)
    })
    };
    let painted = paint_fixture(&scene, 1.0, &visible);
    assert!(has_color(&painted));
    painted.drop_without_applying_deltas();
    assert!(visible.set_technology(42, false));
    assert!(scene.pick([10.0, 10.0], 0.0, &visible).is_none());
    let hidden = paint_fixture(&scene, 1.0, &visible);
    assert!(!has_color(&hidden));
    hidden.drop_without_applying_deltas();
    assert!(!visible.show_technology(42));
    assert_eq!(visible.technology_scope(), Some(scene.key()));
    assert!(!visible.show_technology(42));
    let mut next = scene.key();
    next.epoch += 1;
    visible.test_technology_scope(next, 1);
    assert!(visible.show_technology(42));
}

#[test]
fn cover_rejects_inconsistent_technology_catalog_for_one_view() {
    use crate::{CoverRegion, SceneCover};
    let source = tile(vec![]);
    let first = Scene::from_tile(key(), reply(source.clone())).unwrap();
    let mut decoder = decoder(&source);
    let different = QueryResult {
        key: key(),
        data: TileMetadata {
            tile_id: source.tile_id,
            unavailable_layers: vec![],
            technology_layers: vec![sc_view::response::TechnologyLayer {
                id: 42,
                name: "different".into(),
                kind: sc_view::response::TechnologyLayerKind::Routing,
                direction: None,
                stack_order: 42,
                lower_routing_layer: None,
                content: sc_view::response::LayerContent::Unknown,
            }],
        },
        truncated: false,
        next: None,
    };
    let json =
        serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0", "id":"1", "result":different}))
            .unwrap();
    assert!(
        decoder
            .feed(&framed(FrameKind::Json, json))
            .unwrap()
            .is_empty()
    );
    let responses = decoder
        .feed(&framed(
            FrameKind::Tile,
            encode_tile(&source, &Limits::default()).unwrap(),
        ))
        .unwrap();
    let ViewReply::Tile(reply) = responses.into_iter().next().unwrap().1.unwrap() else {
        panic!("tile")
    };
    let second = Scene::from_tile(key(), reply).unwrap();
    let clip = Rect {
        x: 0.0,
        y: 0.0,
        width: 10.0,
        height: 10.0,
    };
    let regions = vec![
        CoverRegion {
            scene: first,
            clip,
            layer: LayerKind::Instances,
        },
        CoverRegion {
            scene: second,
            clip,
            layer: LayerKind::Pins,
        },
    ];
    assert!(matches!(
        SceneCover::new(key(), regions),
        Err(SceneError::InconsistentTechnologyCatalog)
    ));
}

#[test]
fn endpoint_with_unknown_technology_is_not_painted_or_picked() {
    let scene = Scene::from_tile(key(), reply(tile(vec![]))).unwrap();
    let object = ObjectRef {
        key: key(),
        object: ObjectId {
            kind: ObjectKind::Pin,
            raw: 9,
        },
    };
    let overlay = crate::InspectionOverlay::Endpoint {
        object,
        geometry: sc_view::response::EndpointGeometry::Available {
            source: object.object,
            bounds: [0, 0, 20, 20],
            anchor: [0, 0],
            technology_layer: Some(43),
        },
    };
    let mut visible = SceneVisibility::default();
    visible.test_technology_catalog(key(), scene.metadata_handle().clone());
    assert_eq!(overlay.pick([10.0, 10.0], 0.0, &visible), None);
    assert!(!overlay.visible(
        &TileRecord {
            layer: LayerKind::Pins,
            object: Some(object.object),
            coordinates: [0, 0, 20, 20],
            value: RecordValue::LayerRectangle(43),
        },
        Some(object.object),
        &visible
    ));
}
#[test]
fn cut_toggle_hides_owned_enclosures_and_preserves_overlapping_wire() {
    let mut visible = SceneVisibility::default();
    visible.test_technology_scope(key(), 3);
    let wire = TileRecord {
        layer: LayerKind::Routes,
        object: None,
        coordinates: [0, 0, 20, 20],
        value: RecordValue::LayerRectangle(10),
    };
    let enclosure = TileRecord {
        layer: LayerKind::Vias,
        value: RecordValue::ViaRectangle {
            layer: 10,
            cut_layer: 11,
        },
        ..wire.clone()
    };
    let cut = TileRecord {
        value: RecordValue::ViaRectangle {
            layer: 11,
            cut_layer: 11,
        },
        ..enclosure.clone()
    };
    assert!(visible.show_record(&wire));
    assert!(visible.show_record(&enclosure));
    assert!(visible.show_record(&cut));
    assert!(visible.set_technology(11, false));
    assert!(!visible.show_record(&cut));
    assert!(!visible.show_record(&enclosure));
    assert!(visible.show_record(&wire));
    assert_eq!(enclosure.technology_layer(), Some(10));
    assert!(visible.set_technology(11, true));
    assert!(visible.show_record(&enclosure));
    assert!(visible.set_technology(10, false));
    assert!(!visible.show_record(&wire));
    assert!(!visible.show_record(&enclosure));
    assert!(visible.show_record(&cut));
}
