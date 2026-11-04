use crate::{Fixture, LayerVisibility, ObjectId, ObjectKind, Rect, Viewport};

#[test]
fn full_i32_dbu_bounds_fit_inside_canvas() {
    let mut viewport = Viewport::default();
    let screen = egui::Rect::from_min_size(egui::pos2(20.0, 30.0), egui::vec2(800.0, 600.0));
    viewport.fit(
        Rect {
            x: f64::from(i32::MIN),
            y: -100.0,
            width: f64::from(i32::MAX) - f64::from(i32::MIN),
            height: 1000.0,
        },
        screen,
    );
    assert!(screen.contains(viewport.world_to_screen([f64::from(i32::MIN), -100.0])));
    assert!(screen.contains(viewport.world_to_screen([f64::from(i32::MAX), 900.0])));
}

#[test]
fn invalid_fit_does_not_poison_inverse_transform() {
    let mut viewport = Viewport::default();
    let before = viewport.world_to_screen([12.0, -9.0]);
    viewport.fit(
        Rect {
            x: f64::NAN,
            y: 0.0,
            width: 1.0,
            height: 2.0,
        },
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.0, 100.0)),
    );
    assert_eq!(viewport.world_to_screen([12.0, -9.0]), before);
}

#[test]
fn fixture_ids_are_stable_and_unknown_id_is_safe() {
    let fixture = Fixture::sample();
    assert_eq!(
        fixture.objects().first().map(|object| object.id),
        Some(ObjectId(0))
    );
    assert_eq!(
        fixture.objects().last().map(|object| object.id),
        Some(ObjectId(33))
    );
    assert_eq!(fixture.objects().len(), 34);
    assert!(fixture.object(ObjectId(u32::MAX)).is_none());
    assert_eq!(
        fixture.bounds(),
        Rect {
            x: 65.0,
            y: 44.0,
            width: 870.0,
            height: 553.0
        }
    );
}

#[test]
fn viewport_round_trip_and_zoom_anchor() {
    let mut viewport = Viewport::default();
    viewport.fit(
        Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 50.0,
        },
        egui::Rect::from_min_size(egui::pos2(20.0, 30.0), egui::vec2(400.0, 300.0)),
    );
    let point = [43.0, 21.0];
    let screen = viewport.world_to_screen(point);
    let round_trip = viewport.screen_to_world(screen);
    assert!((round_trip[0] - point[0]).abs() < 0.0001);
    assert!((round_trip[1] - point[1]).abs() < 0.0001);
    viewport.zoom_at(2.0, screen);
    let anchored = viewport.world_to_screen(point);
    assert!((anchored.x - screen.x).abs() < 0.0001);
    assert!((anchored.y - screen.y).abs() < 0.0001);
}

#[test]
fn fit_leaves_visible_margin() {
    let mut viewport = Viewport::default();
    let world = Rect {
        x: 65.0,
        y: 44.0,
        width: 870.0,
        height: 553.0,
    };
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0));
    viewport.fit(world, screen);
    let a = viewport.world_to_screen([world.x, world.y]);
    let b = viewport.world_to_screen([world.x + world.width, world.y + world.height]);
    assert!(a.x >= 20.0 && a.y >= 20.0);
    assert!(b.x <= 980.0 && b.y <= 680.0);
}

#[test]
fn overlap_picks_last_visible_object() {
    let fixture = Fixture::sample();
    let visibility = LayerVisibility::default();
    let point = [321.0, 403.0];
    assert_eq!(fixture.pick(point, &visibility), Some(ObjectId(17)));
}

#[test]
fn hidden_kinds_are_not_picked() {
    let fixture = Fixture::sample();
    let macro_object = fixture
        .objects()
        .iter()
        .find(|object| object.kind == ObjectKind::Macro);
    let Some(macro_object) = macro_object else {
        panic!("sample should contain a macro")
    };
    let point = [macro_object.bounds.x + 1.0, macro_object.bounds.y + 1.0];
    let visibility = LayerVisibility {
        macros: false,
        ..LayerVisibility::default()
    };
    let picked = fixture.pick(point, &visibility);
    assert_eq!(picked, None);
}

#[test]
fn sample_has_dense_passive_placement_without_selectable_ids() {
    let fixture = Fixture::sample();
    assert_eq!(fixture.background_cells().len(), 200_000);
    assert_eq!(fixture.objects().len(), 34);
    assert!(
        fixture
            .background_cells()
            .iter()
            .all(|cell| cell.x >= 83.0 && cell.x + cell.width <= 921.0)
    );
    assert!(
        fixture
            .background_cells()
            .iter()
            .all(|cell| cell.y >= 65.0 && cell.y + cell.height <= 576.0)
    );
    assert!(fixture.background_cells().iter().all(|cell| {
        fixture
            .objects()
            .iter()
            .filter(|object| object.kind == ObjectKind::Macro)
            .all(|object| !cell.intersects(object.bounds))
    }));
}

#[test]
fn floorplan_visibility_defaults_match_approved_canvas() {
    let layers = LayerVisibility::default();
    assert!(layers.cells && layers.macros && layers.ports && layers.boundaries);
    assert!(layers.voltage_areas && layers.bounds && layers.regions);
    assert!(layers.hard_keepouts && layers.soft_keepouts && layers.partial_keepouts);
    assert!(layers.routing_blockages);
    assert!(!layers.rows && !layers.flylines);
}

#[test]
fn marquee_returns_all_visible_ids_in_creation_order() {
    let fixture = Fixture::sample();
    let area = Rect {
        x: 315.0,
        y: 395.0,
        width: 90.0,
        height: 55.0,
    };
    let picked = fixture.pick_many(area, &LayerVisibility::default());
    assert!(picked.contains(&ObjectId(9)));
    assert!(picked.contains(&ObjectId(17)));
    assert!(picked.windows(2).all(|pair| pair[0].0 < pair[1].0));
    let visibility = LayerVisibility {
        macros: false,
        ..LayerVisibility::default()
    };
    let filtered = fixture.pick_many(area, &visibility);
    assert!(!filtered.contains(&ObjectId(9)));
    assert!(filtered.contains(&ObjectId(17)));
}

#[test]
fn timing_cells_match_shared_fixture_positions() {
    let fixture = Fixture::sample();
    let first = fixture
        .object(ObjectId(16))
        .unwrap_or_else(|| panic!("fixture ID 16"));
    assert_eq!(first.name, "op_reg[0]");
    assert_eq!(first.parent, "u_core/u_decode");
    assert_eq!(first.bounds.x, 230.0);
    assert_eq!(first.bounds.y, 402.0);
    let last = fixture
        .object(ObjectId(22))
        .unwrap_or_else(|| panic!("fixture ID 22"));
    assert_eq!(last.name, "capture_reg");
    assert_eq!(last.bounds.x, 750.0);
    assert_eq!(last.bounds.y, 258.0);
}

#[test]
fn macro_labels_elide_to_their_own_rectangle() {
    assert_eq!(
        crate::canvas::elide_label("MEMORY_512X64", 55.0, false),
        "MEMO..."
    );
    assert_eq!(
        crate::canvas::elide_label("u_core/u_memory/bank_0", 55.0, true),
        "...nk_0"
    );
    assert_eq!(crate::canvas::elide_label("bank_0", 90.0, true), "bank_0");
}

#[test]
fn full_view_density_uses_coarser_screen_bins() {
    assert_eq!(crate::canvas::density_bin_size(1.0, 840.0 * 550.0), 2.0);
    assert_eq!(crate::canvas::density_bin_size(2.0, 840.0 * 550.0), 1.0);
}

#[test]
fn timing_path_is_separate_from_selection_and_matches_fixture_order() {
    let fixture = Fixture::sample();
    assert!(LayerVisibility::default().timing_path);
    let points = crate::canvas::timing_path_points(&fixture);
    assert_eq!(points.len(), 7);
    assert_eq!(points.first().copied(), Some([234.0, 403.5]));
    assert_eq!(points.last().copied(), Some([754.0, 259.5]));
}

#[test]
fn first_drag_move_paints_nonzero_marquee_and_release_selects() {
    use egui::{Event, Modifiers, PointerButton, Shape};
    let context = crate::style::test_tokens::context();
    let fixture = Fixture::sample();
    let mut viewport = Viewport::default();
    let visibility = LayerVisibility {
        cells: false,
        ..LayerVisibility::default()
    };
    let origin = egui::pos2(160.0, 118.0);
    let destination = egui::pos2(365.0, 255.0);
    let frame = |events: Vec<Event>, viewport: &mut Viewport| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(500.0, 400.0),
            )),
            events,
            ..Default::default()
        };
        let mut canvas_response = None;
        let mut output = context.run_ui(input, |ui| {
            canvas_response = Some(crate::draw_canvas_with_tool(
                ui,
                &fixture,
                viewport,
                &[],
                &visibility,
                crate::CanvasTool::Select,
            ));
        });
        let shapes = std::mem::take(&mut output.shapes);
        output.drop_without_applying_deltas();
        (shapes, canvas_response.unwrap_or_default())
    };
    frame(vec![], &mut viewport);
    frame(
        vec![
            Event::PointerMoved(origin),
            Event::PointerButton {
                pos: origin,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut viewport,
    );
    let (drag_frame, _) = frame(vec![Event::PointerMoved(destination)], &mut viewport);
    let marquee = drag_frame
        .iter()
        .filter_map(|shape| {
            if let Shape::Rect(rect) = &shape.shape
                && rect.stroke.color == egui::Color32::from_rgb(240, 106, 82)
            {
                Some(rect.rect)
            } else {
                None
            }
        })
        .find(|rect| rect.width() > 50.0 && rect.height() > 50.0);
    assert!(
        marquee.is_some(),
        "first held move should paint a nonzero marquee"
    );
    let (_, release) = frame(
        vec![Event::PointerButton {
            pos: destination,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        &mut viewport,
    );
    assert!(
        release
            .picked_many
            .as_ref()
            .is_some_and(|ids| ids.contains(&ObjectId(0)))
    );
}
#[test]
fn empty_fixture_has_no_selectable_or_passive_sample_geometry() {
    let fixture = Fixture::empty();
    assert!(fixture.objects().is_empty());
    assert_eq!(fixture.background_cells().len(), 0);
}
