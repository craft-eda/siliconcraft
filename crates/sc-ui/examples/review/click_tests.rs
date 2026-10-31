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
        (LayerKind::Instances, ObjectKind::Instance, [10, 10, 90, 90]),
        (LayerKind::Pins, ObjectKind::Pin, [10, 10, 25, 90]),
        (LayerKind::Pins, ObjectKind::IoPin, [70, 10, 90, 90]),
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
