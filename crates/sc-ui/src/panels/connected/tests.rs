use super::*;

#[test]
fn placement_rows_checkbox_refreshes_source_layers_after_native_press_release() {
    let mut session = crate::session::test_support::connected_session();
    session.request_view(sc_render::Rect {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    });
    crate::session::test_support::mark_view_submitted(&mut session);
    let ctx = egui::Context::default();
    let frame = |session: &mut Session, events| {
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| layers(ui, session),
        )
    };
    let output = frame(&mut session, vec![]);
    let point = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == "Placement rows" => {
                Some(egui::pos2(15.0, text.pos.y + text.galley.size().y / 2.0))
            }
            _ => None,
        })
        .expect("actual connected Placement rows control absent");
    output.drop_without_applying_deltas();
    assert!(session.visibility.show(LayerKind::Rows));
    for pressed in [true, false] {
        frame(
            &mut session,
            vec![
                egui::Event::PointerMoved(point),
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        )
        .drop_without_applying_deltas();
    }
    assert!(!session.visibility.show(LayerKind::Rows));
    assert!(session.visibility.show(LayerKind::Die));
    assert!(session.visibility.show(LayerKind::Instances));
    let request = crate::session::test_support::pending_tile_query(&session)
        .expect("Rows checkbox did not refresh source viewport");
    assert!(!request.layers.contains(&LayerKind::Rows));
    assert!(request.layers.contains(&LayerKind::Die));
    assert!(request.layers.contains(&LayerKind::Instances));
    assert!(
        !session.review_view_settled(),
        "old source tile remained settled after Rows input"
    );
}

#[test]
fn pin_categories_named_controls_toggle_independently() {
    let mut session = crate::session::test_support::connected_session();
    session.request_view(sc_render::Rect {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    });
    crate::session::test_support::mark_view_submitted(&mut session);
    let ctx = egui::Context::default();
    let frame = |session: &mut Session, events| {
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| layers(ui, session),
        )
    };
    let output = frame(&mut session, vec![]);
    let positions: Vec<_> = ["Port pins", "Cell pins"]
        .into_iter()
        .map(|label| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => {
                        Some(egui::pos2(15.0, text.pos.y + text.galley.size().y / 2.0))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing control {label}"))
        })
        .collect();
    output.drop_without_applying_deltas();
    for (position, expected) in positions.into_iter().zip([(false, true), (false, false)]) {
        for pressed in [true, false] {
            frame(
                &mut session,
                vec![
                    egui::Event::PointerMoved(position),
                    egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
        assert_eq!(
            (session.visibility.port_pins, session.visibility.cell_pins),
            expected
        );
        assert!(session.visibility.show(LayerKind::Pins));
        let query = crate::session::test_support::pending_tile_query(&session);
        if expected == (false, true) {
            assert!(
                query.is_none(),
                "one child off still requests the shared Pins layer"
            );
        } else {
            let query = query.expect("both pin controls off must refresh the same viewport");
            assert_eq!(
                query.layers,
                vec![
                    LayerKind::Die,
                    LayerKind::Core,
                    LayerKind::Rows,
                    LayerKind::Instances,
                    LayerKind::Blockages,
                    LayerKind::Labels
                ]
            );
        }
    }
}

#[test]
fn console_panel_initializing_finishing_and_unavailable_are_explicit() {
    fn labels(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    labels(shape, out);
                }
            }
            _ => {}
        }
    }
    let mut session = crate::session::test_support::connected_session();
    let ctx = egui::Context::default();
    for width in [900.0, 1440.0] {
        for (state, expected) in [
            (
                crate::console::Attachment::Initializing,
                "Console initializing. Waiting for the connected display…",
            ),
            (
                crate::console::Attachment::Finishing,
                "Finishing the prior console parser. Commands are unavailable until it completes.",
            ),
            (
                crate::console::Attachment::Unavailable,
                "Console unavailable. Reopen the local session.",
            ),
        ] {
            *session.console_attachment() = state;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 700.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    console::body(ui, &mut session);
                },
            );
            output.textures_delta.clear();
            let mut texts = vec![];
            for shape in output.shapes {
                labels(&shape.shape, &mut texts);
            }
            assert!(texts.iter().any(|text| text == expected), "{texts:?}");
            assert!(!texts.iter().any(|text| text == "sc >"));
            assert!(!texts.iter().any(|text| text == "Run"));
        }
    }
}

#[test]
fn net_panel_reports_exact_partial_counts_and_unavailable_fields_from_decoded_page() {
    fn texts(shape: &egui::Shape, output: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => output.push(text.galley.job.text.clone()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    texts(shape, output);
                }
            }
            _ => {}
        }
    }
    let mut session = crate::session::test_support::connected_session();
    let page = crate::session::test_support::net_page(crate::session::test_support::key());
    session.select(vec![ObjectRef {
        key: page.key,
        object: page.data.net,
    }]);
    session.inspection.net_request = Some(sc_view::RequestId(9));
    assert!(session.inspection.accept_net(sc_view::RequestId(9), page));
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700.0, 1000.0),
            )),
            ..Default::default()
        },
        |ui| properties(ui, &mut session),
    );
    output.textures_delta.clear();
    let mut labels = vec![];
    for shape in output.shapes {
        texts(&shape.shape, &mut labels);
    }
    for expected in [
        "Net 0",
        "4 of 2051 endpoints on this page",
        "Omitted endpoints: 2047 · omitted connections: 1 · unavailable geometry: 1",
        "Partial / truncated net page.",
        "Direction and driver role are unavailable in this view.",
        "Geometry unavailable: NoPhysicalIo",
        "Raw net 0 · joining unavailable: SharedOrCyclic",
        "Logical connections",
        "Next net page",
        "CLK",
        "clk[-1]",
    ] {
        assert!(
            labels.iter().any(|text| text == expected),
            "Missing {expected:?} in {labels:?}"
        );
    }
}

#[test]
fn connected_pointer_selection_and_wheel_refresh_use_source_identity_and_viewport() {
    use egui::{Event, Modifiers, PointerButton};
    let mut session = crate::session::test_support::connected_session();
    let ctx = egui::Context::default();
    let frame = |session: &mut Session, events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 480.0),
                )),
                events,
                ..Default::default()
            },
            |ui| canvas(ui, session, crate::app::Tool::Select, 0.0),
        );
        output.textures_delta.clear();
    };
    frame(&mut session, vec![]);
    assert!(session.visibility.port_pins && session.visibility.cell_pins);
    assert_eq!(session.inspection.selected, []);
    let pointer = session.viewport.world_to_screen([15.0, 15.0]);
    assert!(session.canvas.unwrap().contains(pointer));
    frame(
        &mut session,
        vec![
            Event::PointerMoved(pointer),
            Event::PointerButton {
                pos: pointer,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert!(
        session.inspection.selected.is_empty(),
        "a primary press alone selected a cell before the release"
    );
    frame(
        &mut session,
        vec![Event::PointerButton {
            pos: pointer,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(
        session.inspection.selected,
        vec![ObjectRef {
            key: crate::session::test_support::key(),
            object: sc_view::ObjectId {
                kind: sc_view::ObjectKind::Instance,
                raw: 0
            }
        }]
    );
    let before_scale = session.viewport.scale();
    let before_request = crate::session::test_support::pending_rect(&session);
    frame(
        &mut session,
        vec![
            Event::PointerMoved(pointer),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                delta: egui::vec2(0.0, 120.0),
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert!(
        session.viewport.scale() > before_scale,
        "wheel event did not reach the connected viewport"
    );
    assert_ne!(
        crate::session::test_support::pending_rect(&session),
        before_request,
        "wheel navigation did not refresh the visible query bounds"
    );
}

#[test]
fn absent_die_with_nonempty_truncated_geometry_does_not_infer_design_fit() {
    let mut session = crate::session::test_support::absent_die_session();
    session.fit_pending = true; // An old generic fit request must not activate a scene-envelope fallback.
    let before = session.viewport.screen_to_world(egui::pos2(500.0, 300.0));
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        canvas(ui, &mut session, crate::app::Tool::Select, 0.0);
    });
    output.textures_delta.clear();
    let after = session.viewport.screen_to_world(egui::pos2(500.0, 300.0));
    assert!(
        (after[0] - before[0]).abs() < 1e-12 && (after[1] - before[1]).abs() < 1e-12,
        "truncated record envelope silently changed the design fit: {before:?} -> {after:?}"
    );
    assert!(session.scene.as_ref().unwrap().metadata().truncated);
    assert_eq!(
        session.scene.as_ref().unwrap().records()[0].coordinates,
        [10000, 20000, 10100, 20300]
    );
    assert!(session.status.contains("Fit design unavailable"));
}

#[test]
#[ignore = "requires explicit SC_UI_FIT_CHECKPOINT source20 and matching SC_UI_FIT_SC"]
#[allow(
    clippy::too_many_lines,
    clippy::disallowed_methods,
    reason = "one real source session exercises raw canvas selection, correlated properties and Fit activation"
)]
fn source_canvas_click_fits_exact_property_geometry_without_browse_row() {
    use egui::{Event, Modifiers, PointerButton};
    use sc_view::{ObjectId, ObjectKind, response::ObjectGeometry};
    use std::time::{Duration, Instant};
    let input = |name| {
        std::env::var_os(name)
            .unwrap_or_else(|| panic!("explicit {name} required"))
            .into()
    };
    crate::with_local_shutdown(|workers| {
        let mut session = Session::open_tracked(
            input("SC_UI_FIT_CHECKPOINT"),
            Some(input("SC_UI_FIT_SC")),
            &workers,
        )
        .unwrap();
        let await_page = |session: &mut Session, properties: bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                session.poll();
                if session.ready() && (!properties || session.inspection.properties.is_some()) {
                    break;
                }
                assert!(!session.disconnected, "{}", session.status);
                assert!(
                    Instant::now() < deadline,
                    "source fit timeout: {}",
                    session.status
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        await_page(&mut session, false);
        let key = session.displayed_key().unwrap();
        let object = ObjectId {
            kind: ObjectKind::Instance,
            raw: 0,
        };
        let full = [460, 0, 1840, 2720];
        let clipped = [500, 100, 510, 110];
        session.scene = Some(
            sc_render::Scene::from_tile(
                key,
                crate::session::test_support::decode_for(
                    key,
                    vec![sc_view::tile::TileRecord {
                        layer: LayerKind::Instances,
                        object: Some(object),
                        coordinates: clipped,
                        value: sc_view::tile::RecordValue::Rectangle,
                    }],
                    false,
                ),
            )
            .unwrap(),
        );
        session.inspection.rows = None;
        assert_eq!(session.inspection.selected, []);
        assert!(session.inspection.full_bounds.is_none());
        let ctx = egui::Context::default();
        let frame = |session: &mut Session, events, panel| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 700.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if panel {
                        properties(ui, session);
                    } else {
                        canvas(ui, session, crate::app::Tool::Select, 0.0);
                    }
                },
            );
            output.textures_delta.clear();
            output
        };
        frame(&mut session, vec![], false).drop_without_applying_deltas();
        // Zoom to make the clipped record a deliberate, unambiguous click target.
        session.viewport.fit(
            sc_render::Rect {
                x: 400.0,
                y: 0.0,
                width: 200.0,
                height: 200.0,
            },
            session.canvas.unwrap(),
        );
        let point = session.viewport.world_to_screen([505.0, 105.0]);
        assert_eq!(
            session.scene.as_ref().unwrap().records()[0].coordinates,
            clipped
        );
        for pressed in [true, false] {
            frame(
                &mut session,
                vec![
                    Event::PointerMoved(point),
                    Event::PointerButton {
                        pos: point,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                false,
            )
            .drop_without_applying_deltas();
            if pressed {
                assert_eq!(session.inspection.selected, []);
            }
        }
        assert_eq!(session.inspection.selected, [ObjectRef { key, object }]);
        assert!(
            session.inspection.full_bounds.is_none(),
            "a clipped tile supplied fitting bounds before properties"
        );
        await_page(&mut session, true);
        let page = session.inspection.properties.as_ref().unwrap();
        assert_eq!(page.key, key);
        assert_eq!(page.data.object, object);
        assert_eq!(
            page.data.geometry,
            ObjectGeometry::Available { bounds: full }
        );
        assert!(
            !session
                .inspection
                .rows
                .as_ref()
                .is_some_and(|rows| rows.data.iter().any(|row| row.object == object))
        );
        assert_eq!(session.inspection.full_bounds, Some(full));
        let output = frame(&mut session, vec![], true);
        let fit = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == "Fit selected" => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            })
            .expect("Fit selected button missing");
        output.drop_without_applying_deltas();
        for pressed in [true, false] {
            frame(
                &mut session,
                vec![
                    Event::PointerMoved(fit),
                    Event::PointerButton {
                        pos: fit,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                true,
            )
            .drop_without_applying_deltas();
        }
        assert!(
            session.fit_pending,
            "Fit selected was disabled or did not activate"
        );
        frame(&mut session, vec![], false).drop_without_applying_deltas();
        let canvas = session.canvas.unwrap();
        let center = session.viewport.screen_to_world(canvas.center());
        assert!(
            (center[0] - 1150.0).abs() < 0.001 && (center[1] - 1360.0).abs() < 0.001,
            "fitted clipped bounds: {center:?}"
        );
        for corner in [[460.0, 0.0], [1840.0, 2720.0]] {
            assert!(
                canvas
                    .shrink(1.0)
                    .contains(session.viewport.world_to_screen(corner)),
                "full source corner outside fitted canvas: {corner:?}"
            );
        }
        eprintln!(
            "source fit key={key:?} object={object:?} clipped={clipped:?} full={full:?} center={center:?}"
        );
    });
}
