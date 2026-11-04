use super::*;
use sc_view::{
    LeaseId, RequestId, SessionId,
    client::{ResponseDecoder, ViewReply},
    frame::{Frame, FrameKind, encode_frame},
    limits::Limits,
    request::{Request, TileQuery},
    response::{Property, QueryResult, TileMetadata},
    tile::{RecordValue, Tile, TileRecord, encode_tile},
};

fn key() -> ViewKey {
    ViewKey {
        session: SessionId([7; 16]),
        design: 1,
        generation: 2,
        epoch: 3,
        revision: 4,
    }
}
fn expected() -> ObjectRef {
    ObjectRef {
        key: key(),
        object: ObjectId {
            kind: ObjectKind::Instance,
            raw: 0,
        },
    }
}
fn scene() -> sc_render::Scene {
    scene_with_bounds([10, 10, 90, 90])
}
fn scene_with_bounds(instance_bounds: [i32; 4]) -> sc_render::Scene {
    scene_with_obstruction(instance_bounds, [70, 10, 90, 90])
}

#[test]
fn whole_cover_records_include_each_region_once_and_drop_unowned_backing() {
    use sc_render::{CoverRegion, Rect, SceneCover};
    let left = scene_with_bounds([10, 10, 90, 90]);
    let right = scene_with_bounds([110, 10, 190, 90]);
    let clip = |x| Rect {
        x,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    };
    let cover = SceneCover::new(
        key(),
        vec![
            CoverRegion {
                scene: left.clone(),
                clip: clip(0.0),
                layer: LayerKind::Instances,
            },
            CoverRegion {
                scene: right,
                clip: clip(100.0),
                layer: LayerKind::Instances,
            },
            // This scene contains instance records, but owns only the Pins layer.
            CoverRegion {
                scene: left,
                clip: clip(0.0),
                layer: LayerKind::Pins,
            },
        ],
    )
    .unwrap();
    let records = super::super::coverage::cover_records(&cover);
    let instances = records
        .iter()
        .filter(|record| record.layer == LayerKind::Instances)
        .collect::<Vec<_>>();
    assert_eq!(instances.len(), 2);
    assert!(
        instances
            .iter()
            .any(|record| record.coordinates == [10, 10, 90, 90])
    );
    assert!(
        instances
            .iter()
            .any(|record| record.coordinates == [110, 10, 190, 90])
    );
}

#[test]
fn whole_cover_counts_crossing_source_body_once_and_rejects_outside_clip() {
    use sc_render::{CoverRegion, Rect, SceneCover};
    let crossing = scene_with_bounds([10, 10, 90, 90]);
    let cover = SceneCover::new(
        key(),
        vec![
            CoverRegion {
                scene: crossing.clone(),
                clip: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 50.0,
                    height: 100.0,
                },
                layer: LayerKind::Instances,
            },
            CoverRegion {
                scene: crossing.clone(),
                clip: Rect {
                    x: 50.0,
                    y: 0.0,
                    width: 50.0,
                    height: 100.0,
                },
                layer: LayerKind::Instances,
            },
            CoverRegion {
                scene: crossing,
                clip: Rect {
                    x: 100.0,
                    y: 0.0,
                    width: 50.0,
                    height: 100.0,
                },
                layer: LayerKind::Instances,
            },
        ],
    )
    .unwrap();
    let records = super::super::coverage::cover_records(&cover);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].coordinates, [10, 10, 90, 90]);
}
fn scene_with_obstruction(instance_bounds: [i32; 4], obstruction: [i32; 4]) -> sc_render::Scene {
    let limits = Limits::default();
    let rect = sc_core::geom::Rect::new(
        sc_core::geom::Point { x: 0, y: 0 },
        sc_core::geom::Point { x: 100, y: 100 },
    );
    let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
    decoder
        .expect(
            RequestId(1),
            &Request::TileQuery(TileQuery {
                min_area: 0,
                bounds: sc_view::request::TileBounds::Clipped,
                lease: LeaseId(1),
                key: key(),
                rect,
                lod: 3,
                layers: vec![LayerKind::Instances, LayerKind::Pins],
                max_records: 100,
            }),
        )
        .unwrap();
    let frame = |kind, payload| {
        encode_frame(
            &Frame {
                kind,
                request_id: 1,
                payload,
            },
            &limits,
        )
        .unwrap()
    };
    let metadata = QueryResult {
        key: key(),
        data: TileMetadata {
            tile_id: 1,
            unavailable_layers: vec![],
            technology_layers: vec![],
        },
        truncated: false,
        next: None,
    };
    decoder
        .feed(&frame(
            FrameKind::Json,
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":"1","result":metadata})).unwrap(),
        ))
        .unwrap();
    let records = [
        (LayerKind::Instances, ObjectKind::Instance, instance_bounds),
        (LayerKind::Pins, ObjectKind::Pin, [10, 10, 25, 90]),
        (LayerKind::Pins, ObjectKind::IoPin, obstruction),
    ]
    .map(|(layer, kind, coordinates)| TileRecord {
        layer,
        object: Some(ObjectId { kind, raw: 0 }),
        coordinates,
        value: RecordValue::Rectangle,
    })
    .to_vec();
    let tile = Tile {
        key: key(),
        tile_id: 1,
        lod: 3,
        records,
        label_pool: vec![],
    };
    let ViewReply::Tile(reply) = decoder
        .feed(&frame(
            FrameKind::Tile,
            encode_tile(&tile, &limits).unwrap(),
        ))
        .unwrap()
        .pop()
        .unwrap()
        .1
        .unwrap()
    else {
        panic!("missing decoded tile");
    };
    sc_render::Scene::from_tile(key(), reply).unwrap()
}

#[test]
fn click_completion_accepts_exact_scene_without_hierarchy_bounds() {
    let page = QueryResult {
        key: key(),
        data: PropertyPage {
            object: expected().object,
            properties: vec![Property::Name("independent".into())],
            geometry: sc_view::response::ObjectGeometry::Available {
                bounds: [10, 10, 90, 90],
            },
        },
        truncated: false,
        next: None,
    };
    let probe = ClickProbe::new(
        page.data.clone(),
        [10, 10, 90, 90],
        [0, 0, 100, 100],
        json!({}),
    );
    assert_eq!(
        probe.verify_completion(expected(), &[expected()], Some(&page), None, &scene()),
        Ok(true),
        "real click properties must not depend on which hierarchy rows are open"
    );
}

#[test]
fn click_completion_waits_for_properties_with_or_without_prior_bounds() {
    let page = QueryResult {
        key: key(),
        data: PropertyPage {
            object: expected().object,
            properties: vec![Property::Name("independent".into())],
            geometry: sc_view::response::ObjectGeometry::Available {
                bounds: [10, 10, 90, 90],
            },
        },
        truncated: false,
        next: None,
    };
    let probe = ClickProbe::new(
        page.data.clone(),
        [10, 10, 90, 90],
        [0, 0, 100, 100],
        json!({}),
    );
    let scene = scene();
    for bounds in [None, Some([10, 10, 90, 90])] {
        assert_eq!(
            probe.verify_completion(expected(), &[expected()], None, bounds, &scene),
            Ok(false)
        );
        assert_eq!(
            probe.verify_completion(expected(), &[expected()], Some(&page), bounds, &scene),
            Ok(true)
        );
    }
}

#[test]
fn click_completion_rejects_wrong_completed_bounds_scene_and_incomplete_properties() {
    let mut page = QueryResult {
        key: key(),
        data: PropertyPage {
            object: expected().object,
            properties: vec![Property::Name("independent".into())],
            geometry: sc_view::response::ObjectGeometry::Available {
                bounds: [10, 10, 90, 90],
            },
        },
        truncated: false,
        next: None,
    };
    let probe = ClickProbe::new(
        page.data.clone(),
        [10, 10, 90, 90],
        [0, 0, 100, 100],
        json!({}),
    );
    assert!(
        probe
            .verify_completion(
                expected(),
                &[expected()],
                Some(&page),
                Some([11, 10, 90, 90]),
                &scene()
            )
            .unwrap_err()
            .contains("completed inspection bounds contradict")
    );
    for clipped in [[10, 10, 89, 90], [11, 10, 90, 90]] {
        assert!(
            probe
                .verify_completion(
                    expected(),
                    &[expected()],
                    Some(&page),
                    None,
                    &scene_with_bounds(clipped)
                )
                .unwrap_err()
                .contains("independent full source bounds")
        );
    }
    assert!(
        probe
            .verified_bounds(
                ObjectRef {
                    key: ViewKey { epoch: 9, ..key() },
                    ..expected()
                },
                &scene(),
                None
            )
            .unwrap_err()
            .contains("another view key")
    );
    page.truncated = true;
    assert!(
        probe
            .verify_completion(expected(), &[expected()], Some(&page), None, &scene())
            .unwrap_err()
            .contains("property page is incomplete")
    );
    page.truncated = false;
    page.next = Some(sc_view::request::Cursor("more".into()));
    assert!(
        probe
            .verify_completion(expected(), &[expected()], Some(&page), None, &scene())
            .unwrap_err()
            .contains("property page is incomplete")
    );
}
fn draw(
    ctx: &egui::Context,
    scene: &sc_render::Scene,
    viewport: &mut sc_render::Viewport,
    mut input: egui::RawInput,
) -> sc_render::SceneResponse {
    input.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(640.0, 480.0),
    ));
    let mut result = sc_render::SceneResponse::default();
    ctx.run_ui(input, |ui| {
        result = sc_render::draw_scene(
            ui,
            scene,
            viewport,
            &[],
            &sc_render::SceneVisibility::default(),
            sc_render::CanvasTool::Select,
        );
    })
    .drop_without_applying_deltas();
    result
}

#[test]
fn maintained_click_input_reaches_real_canvas_on_release_with_both_pin_categories() {
    let scene = scene();
    let ctx = egui::Context::default();
    let mut viewport = sc_render::Viewport::default();
    viewport.fit(
        sc_render::Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        },
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0)),
    );
    draw(&ctx, &scene, &mut viewport, egui::RawInput::default());
    let mut click = ClickInput::new(viewport.world_to_screen([50.0, 50.0]));
    let mut input = egui::RawInput::default();
    click.input(&mut input, ctx.cumulative_frame_nr());
    assert!(draw(&ctx, &scene, &mut viewport, input).picked.is_none());
    assert!(click.verify().unwrap_err().contains("later release"));
    // Neither a bypassed input hook nor a missing release can produce selection.
    assert!(
        draw(&ctx, &scene, &mut viewport, egui::RawInput::default())
            .picked
            .is_none()
    );
    click.rendered_press();
    let mut input = egui::RawInput::default();
    click.input(&mut input, ctx.cumulative_frame_nr());
    let actual = draw(&ctx, &scene, &mut viewport, input);
    click.verify().unwrap();
    assert_eq!(actual.picked, Some(expected()));
    assert!(actual.picked_many.is_none());
    let page = PropertyPage {
        object: expected().object,
        properties: vec![Property::Name("independent".into())],
        geometry: sc_view::response::ObjectGeometry::Available {
            bounds: [10, 10, 90, 90],
        },
    };
    verify_selection(expected(), &[actual.picked.unwrap()], key(), &page).unwrap();
}

#[test]
fn click_input_rejects_same_frame_and_canvas_drag() {
    let scene = scene();
    let ctx = egui::Context::default();
    let mut viewport = sc_render::Viewport::default();
    viewport.fit(
        sc_render::Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        },
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0)),
    );
    draw(&ctx, &scene, &mut viewport, egui::RawInput::default());
    let mut click = ClickInput::new(viewport.world_to_screen([40.0, 40.0]));
    let mut input = egui::RawInput::default();
    click.input(&mut input, 1);
    draw(&ctx, &scene, &mut viewport, input);
    click.rendered_press();
    click.point = viewport.world_to_screen([60.0, 60.0]);
    draw(
        &ctx,
        &scene,
        &mut viewport,
        egui::RawInput {
            events: vec![egui::Event::PointerMoved(click.point)],
            ..Default::default()
        },
    );
    let mut input = egui::RawInput::default();
    click.input(&mut input, 1);
    let actual = draw(&ctx, &scene, &mut viewport, input);
    assert!(click.verify().unwrap_err().contains("later release"));
    assert!(
        actual.picked.is_none(),
        "drag fabricated a click: {actual:?}"
    );
}

#[test]
fn click_selection_rejects_wrong_kind_raw_id_full_key_and_property_owner() {
    let page = PropertyPage {
        object: expected().object,
        properties: vec![],
        geometry: sc_view::response::ObjectGeometry::Available {
            bounds: [10, 10, 90, 90],
        },
    };
    for wrong in [
        ObjectRef {
            object: ObjectId {
                kind: ObjectKind::Pin,
                raw: 0,
            },
            ..expected()
        },
        ObjectRef {
            object: ObjectId {
                raw: 1,
                ..expected().object
            },
            ..expected()
        },
        ObjectRef {
            key: ViewKey { epoch: 9, ..key() },
            ..expected()
        },
    ] {
        assert!(
            verify_selection(expected(), &[wrong], key(), &page)
                .unwrap_err()
                .contains("full ObjectRef")
        );
    }
    let wrong = PropertyPage {
        object: ObjectId {
            raw: 1,
            ..page.object
        },
        ..page.clone()
    };
    assert!(
        verify_selection(expected(), &[expected()], key(), &wrong)
            .unwrap_err()
            .contains("property scope or object")
    );
    assert!(
        verify_selection(
            expected(),
            &[expected()],
            ViewKey {
                revision: 9,
                ..key()
            },
            &page
        )
        .unwrap_err()
        .contains("property scope or object")
    );
}

#[test]
fn independent_center_is_not_relocated_around_a_port_pin_obstruction() {
    let scene = scene_with_obstruction([10, 10, 90, 90], [40, 40, 60, 60]);
    let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
    let mut viewport = sc_render::Viewport::physical();
    viewport.fit(
        sc_render::Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        },
        canvas,
    );
    let visible = sc_render::SceneVisibility::default();
    let point = click_point([10, 10, 90, 90], &viewport, canvas).unwrap();
    assert_eq!(
        scene.pick([23.0, 23.0], 4.0 / viewport.scale(), &visible),
        Some(expected()),
        "inset winner exists but must not move the center"
    );
    assert_eq!(
        point,
        viewport.world_to_screen([50.0, 50.0]),
        "picker-guided inset search moved an independently fixed center"
    );
    let ctx = egui::Context::default();
    draw(&ctx, &scene, &mut viewport, egui::RawInput::default());
    let mut click = ClickInput::new(point);
    let mut input = egui::RawInput::default();
    click.input(&mut input, 1);
    draw(&ctx, &scene, &mut viewport, input);
    click.rendered_press();
    let mut input = egui::RawInput::default();
    click.input(&mut input, 2);
    let actual = draw(&ctx, &scene, &mut viewport, input);
    let obstruction = ObjectRef {
        object: ObjectId {
            kind: ObjectKind::IoPin,
            raw: 0,
        },
        ..expected()
    };
    assert_eq!(actual.picked, Some(obstruction));
    assert!(
        verify_selection(
            expected(),
            &[actual.picked.unwrap()],
            key(),
            &PropertyPage {
                object: expected().object,
                properties: vec![],
                geometry: sc_view::response::ObjectGeometry::Available {
                    bounds: [10, 10, 90, 90]
                },
            }
        )
        .unwrap_err()
        .contains("full ObjectRef")
    );
}

#[test]
fn zoom_wheel_uses_one_actual_event_and_changes_the_real_canvas_camera() {
    let scene = scene();
    let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
    let mut viewport = sc_render::Viewport::physical();
    viewport.fit(
        sc_render::Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        },
        canvas,
    );
    let ctx = egui::Context::default();
    draw(&ctx, &scene, &mut viewport, egui::RawInput::default());
    let before = viewport.scale();
    let mut wheel = WheelInput {
        point: canvas.center(),
        delta: -1200.0,
        frame: None,
    };
    let mut input = egui::RawInput::default();
    wheel.input(&mut input, 10);
    draw(&ctx, &scene, &mut viewport, input);
    assert!(
        viewport.scale() < before,
        "wheel event never reached actual canvas"
    );
    assert_eq!(wheel.frame, Some(10));
    let mut next = egui::RawInput::default();
    wheel.input(&mut next, 11);
    assert!(next.events.is_empty(), "wheel sequence retried input");
}

#[test]
fn wide_click_requires_observed_empty_marquee_and_rejects_retained_selection_and_properties() {
    assert!(verify_empty_state(&[], false, true, true).is_ok());
    assert!(verify_empty_state(&[], false, false, false).is_ok());
    assert!(
        verify_empty_state(&[expected()], false, true, true)
            .unwrap_err()
            .contains("empty selected values")
    );
    assert!(
        verify_empty_state(&[], true, true, true)
            .unwrap_err()
            .contains("previous properties")
    );
    assert!(
        verify_empty_state(&[], false, true, false)
            .unwrap_err()
            .contains("bypassed actual empty marquee")
    );
}

#[test]
fn actual_empty_marquee_clears_previous_cell_only_after_rendered_drag_release() {
    let scene = scene();
    let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
    let mut viewport = sc_render::Viewport::physical();
    viewport.fit(
        sc_render::Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        },
        canvas,
    );
    let ctx = egui::Context::default();
    draw(&ctx, &scene, &mut viewport, egui::RawInput::default());
    let mut marquee = MarqueeInput {
        start: egui::pos2(15.0, 15.0),
        end: egui::pos2(30.0, 30.0),
        phase: 0,
        press_frame: None,
        release_frame: None,
    };
    for frame in 1..=3 {
        let mut input = egui::RawInput::default();
        marquee.input(&mut input, frame);
        let response = draw(&ctx, &scene, &mut viewport, input);
        if frame < 3 {
            assert!(response.picked_many.is_none());
            assert!(!response.clear_selection);
        } else {
            assert_eq!(response.picked_many, Some(vec![]));
            assert!(response.clear_selection);
        }
        marquee.rendered();
    }
    assert_eq!(marquee.press_frame, Some(1));
    assert_eq!(marquee.release_frame, Some(3));
    assert_eq!(marquee.phase, 5);
}

#[test]
fn precomputed_wheel_drains_to_die_margin_and_fixed_clear_box_without_camera_retry() {
    let scene = scene();
    let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
    let mut viewport = sc_render::Viewport::physical();
    viewport.fit(
        sc_render::Rect {
            x: 10.0,
            y: 10.0,
            width: 80.0,
            height: 80.0,
        },
        canvas,
    );
    let ctx = egui::Context::default();
    draw(&ctx, &scene, &mut viewport, egui::RawInput::default());
    let die = [0, 0, 20000, 10000];
    let mut wheel = wheel_for_die(&viewport, canvas, die).unwrap();
    let mut input = egui::RawInput::default();
    wheel.input(&mut input, 1);
    draw(&ctx, &scene, &mut viewport, input);
    let mut stable = 0;
    for _ in 0..240 {
        let before = viewport.scale();
        draw(&ctx, &scene, &mut viewport, egui::RawInput::default());
        if before.to_bits() == viewport.scale().to_bits() {
            stable += 1;
        } else {
            stable = 0;
        }
        if stable == 3 {
            break;
        }
    }
    assert_eq!(stable, 3, "actual smooth scrolling did not drain");
    for world in [[0.0, 0.0], [20000.0, 10000.0]] {
        assert!(
            canvas
                .shrink(40.0)
                .contains(viewport.world_to_screen(world)),
            "die corner outside independent margin"
        );
    }
    let marquee = empty_marquee(&viewport, canvas, die).unwrap();
    assert!(marquee.start.distance(marquee.end) > 6.0);
    assert!(
        empty_marquee(&viewport, canvas, [-1000000, -1000000, 1000000, 1000000])
            .err()
            .unwrap()
            .contains("no usable canvas margin")
    );
}

#[test]
fn zoom_evidence_retains_four_fixed_slots_and_only_the_first_observed_pending_transition() {
    let mut probe = ClickProbe::local(std::path::Path::new("input.sckpt"), "hash");
    assert_eq!(probe.snapshots.len(), 4);
    assert_eq!(probe.pending_frames, 0);
    assert!(
        probe.snapshots[1].is_none(),
        "unobserved pending interval was fabricated"
    );
    probe.snapshots[0] = Some(json!({"phase":"before_wheel"}));
    probe.observe_pending(json!({"phase":"pending","frame":11}));
    probe.observe_pending(json!({"phase":"pending","frame":12}));
    probe.snapshots[2] = Some(json!({"phase":"settled_wider"}));
    probe.snapshots[3] = Some(json!({"phase":"wide_click_release"}));
    assert_eq!(probe.pending_frames, 2);
    assert_eq!(probe.snapshots[1].as_ref().unwrap()["frame"], 11);
    assert_eq!(probe.snapshots.iter().filter(|s| s.is_some()).count(), 4);
}

#[test]
fn settled_partial_die_is_rejected_even_with_valid_top_left_empty_marquee() {
    let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
    let mut viewport = sc_render::Viewport::physical();
    viewport.fit(
        sc_render::Rect {
            x: 0.0,
            y: 0.0,
            width: 10000.0,
            height: 10000.0,
        },
        canvas,
    );
    let scene = scene();
    let ctx = egui::Context::default();
    let scale = viewport.scale();
    for _ in 0..3 {
        draw(&ctx, &scene, &mut viewport, egui::RawInput::default());
        assert_eq!(viewport.scale().to_bits(), scale.to_bits());
    }
    let die = [0, 0, 20000, 10000];
    let projected = egui::Rect::from_two_pos(
        viewport.world_to_screen([0.0, 0.0]),
        viewport.world_to_screen([20000.0, 10000.0]),
    );
    let clear_box = egui::Rect::from_min_max(
        canvas.min + egui::vec2(8.0, 8.0),
        canvas.min + egui::vec2(24.0, 24.0),
    );
    assert!(canvas.contains_rect(clear_box));
    assert!(
        !clear_box.intersects(projected),
        "negative control must pass the old empty-box check"
    );
    assert!(
        projected.right() > canvas.right(),
        "opposite source die edge must be clipped"
    );
    let error = empty_marquee(&viewport, canvas, die)
        .err()
        .expect("settled partial die incorrectly accepted");
    assert!(
        error.contains("full independent die plus 40-point margin"),
        "{error}"
    );
}
