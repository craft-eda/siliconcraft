use crate::{
    CanvasTool, InspectionOverlay, Rect, Scene, SceneVisibility, Viewport,
    canvas::{BOUND, CELL, CORE, DIE, MACRO, ROW, SELECTED},
    scene::record_bounds,
};
use egui::{Color32, Painter, Pos2, Sense, Stroke, StrokeKind, Ui};
use sc_view::{ObjectRef, request::LayerKind, tile::RecordValue};

/// Real source identities and world DBU from the last canvas frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneResponse {
    pub picked: Option<ObjectRef>,
    pub picked_many: Option<Vec<ObjectRef>>,
    pub clear_selection: bool,
    pub pointer: Option<[f64; 2]>,
}

/// Draw only supplied world geometry and handle the existing pointer tools.
/// All real-scene conversion, fitting and interaction uses positive Y up.
#[allow(
    clippy::too_many_lines,
    reason = "the input tool and ordered painting share one canvas frame"
)]
pub fn draw_scene(
    ui: &mut Ui,
    scene: &Scene,
    viewport: &mut Viewport,
    selected: &[ObjectRef],
    visibility: &SceneVisibility,
    tool: CanvasTool,
) -> SceneResponse {
    draw_scene_with_overlay(ui, scene, viewport, selected, visibility, tool, None)
}

/// Draw a same-view bounded inspection overlay above the viewport records.
#[allow(
    clippy::too_many_lines,
    reason = "the input tool and ordered painting share one canvas frame"
)]
pub fn draw_scene_with_overlay(
    ui: &mut Ui,
    scene: &Scene,
    viewport: &mut Viewport,
    selected: &[ObjectRef],
    visibility: &SceneVisibility,
    tool: CanvasTool,
    overlay: Option<InspectionOverlay<'_>>,
) -> SceneResponse {
    let overlay = overlay.filter(|overlay| overlay.key() == scene.key());
    viewport.use_physical_coordinates();
    let (canvas, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let mut result = SceneResponse::default();
    let pan_drag = response.dragged_by(egui::PointerButton::Middle)
        || ((tool == CanvasTool::Pan || ui.input(|input| input.key_down(egui::Key::Space)))
            && response.dragged_by(egui::PointerButton::Primary));
    if pan_drag {
        viewport.pan(ui.input(|input| input.pointer.delta()));
    }
    if response.hovered() {
        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
        if scroll != 0.0
            && let Some(pointer) = response.hover_pos()
        {
            viewport.zoom_at((f64::from(scroll) * 0.002).exp(), pointer);
        }
    }
    let marquee_id = response.id.with("scene_marquee_origin");
    let primary_drag = response.dragged_by(egui::PointerButton::Primary) && !pan_drag;
    if response.drag_started_by(egui::PointerButton::Primary)
        && !pan_drag
        && tool != CanvasTool::Pan
        && let Some(origin) = ui.input(|input| input.pointer.press_origin())
    {
        ui.ctx()
            .data_mut(|data| data.insert_temp(marquee_id, origin));
    }
    let marquee_origin = ui.ctx().data(|data| data.get_temp::<Pos2>(marquee_id));
    let marquee_pointer = ui.input(|input| input.pointer.interact_pos());
    if response.drag_stopped_by(egui::PointerButton::Primary) {
        ui.ctx()
            .data_mut(|data| data.remove_temp::<Pos2>(marquee_id));
        if let (Some(origin), Some(pointer)) = (marquee_origin, marquee_pointer) {
            let a = viewport.screen_to_world(origin);
            let b = viewport.screen_to_world(pointer);
            let area = Rect {
                x: a[0].min(b[0]),
                y: a[1].min(b[1]),
                width: (a[0] - b[0]).abs(),
                height: (a[1] - b[1]).abs(),
            };
            match tool {
                CanvasTool::Select => {
                    let mut ids = scene.pick_many(area, visibility);
                    if let Some(overlay) = overlay {
                        for object in overlay.pick_many(area, visibility) {
                            if !ids.contains(&object) {
                                ids.push(object);
                            }
                        }
                    }
                    result.clear_selection = ids.is_empty();
                    result.picked_many = Some(ids);
                }
                CanvasTool::Zoom => viewport.fit(area, canvas),
                CanvasTool::Pan => {}
            }
        }
    }
    if let Some(pointer) = response.hover_pos() {
        let world = viewport.screen_to_world(pointer);
        result.pointer = Some(world);
        if response.clicked_by(egui::PointerButton::Primary) && !pan_drag {
            match tool {
                CanvasTool::Select => {
                    result.picked = overlay
                        .and_then(|overlay| overlay.pick(world, 4.0 / viewport.scale(), visibility))
                        .or_else(|| scene.pick(world, 4.0 / viewport.scale(), visibility));
                    result.clear_selection = result.picked.is_none();
                }
                CanvasTool::Zoom => viewport.zoom_at(1.5, pointer),
                CanvasTool::Pan => {}
            }
        }
    }
    let painter = ui.painter_at(canvas);
    paint_scene(&painter, scene, viewport, selected, visibility);
    if let Some(overlay) = overlay {
        paint_overlay(&painter, overlay, viewport, selected, visibility);
    }
    if primary_drag && let (Some(origin), Some(pointer)) = (marquee_origin, marquee_pointer) {
        painter.rect_stroke(
            egui::Rect::from_two_pos(origin, pointer).intersect(canvas),
            0.0,
            Stroke::new(1.5, SELECTED),
            StrokeKind::Inside,
        );
    }
    result
}

fn paint_overlay(
    painter: &Painter,
    overlay: InspectionOverlay<'_>,
    viewport: &Viewport,
    selected: &[ObjectRef],
    visibility: &SceneVisibility,
) {
    for record in overlay
        .records()
        .filter(|record| overlay.visible(record.layer, visibility))
    {
        if record.value == RecordValue::LogicalSegment {
            let [x0, y0, x1, y1] = record.coordinates.map(f64::from);
            painter.line_segment(
                [
                    viewport.world_to_screen([x0, y0]),
                    viewport.world_to_screen([x1, y1]),
                ],
                Stroke::new(1.0, layer_color(LayerKind::LogicalConnections)),
            );
        } else {
            let rect = screen_rect(viewport, record_bounds(&record));
            if rect.intersects(painter.clip_rect()) {
                painter.rect_stroke(
                    rect.expand(2.0),
                    0.0,
                    Stroke::new(1.5, MACRO),
                    StrokeKind::Outside,
                );
                if record.object.is_some_and(|object| {
                    selected.contains(&ObjectRef {
                        key: overlay.key(),
                        object,
                    })
                }) || matches!(overlay, InspectionOverlay::Net {key,page} if selected.contains(&ObjectRef {key,object:page.net}))
                {
                    painter.rect_stroke(
                        rect.expand(3.0),
                        0.0,
                        Stroke::new(2.0, SELECTED),
                        StrokeKind::Outside,
                    );
                }
            }
        }
    }
}

fn screen_rect(viewport: &Viewport, bounds: Rect) -> egui::Rect {
    egui::Rect::from_two_pos(
        viewport.world_to_screen([bounds.x, bounds.y]),
        viewport.world_to_screen([bounds.x + bounds.width, bounds.y + bounds.height]),
    )
}

fn layer_color(layer: LayerKind) -> Color32 {
    match layer {
        LayerKind::Die => DIE,
        LayerKind::Core => CORE,
        LayerKind::Rows => ROW,
        LayerKind::Instances => CELL,
        LayerKind::Pins => MACRO,
        LayerKind::Blockages => BOUND,
        LayerKind::Labels | LayerKind::LogicalConnections => Color32::WHITE,
        LayerKind::Density => Color32::TRANSPARENT,
    }
}

fn paint_scene(
    painter: &Painter,
    scene: &Scene,
    viewport: &Viewport,
    selected: &[ObjectRef],
    visibility: &SceneVisibility,
) {
    let canvas = painter.clip_rect();
    painter.rect_filled(canvas, 0.0, Color32::BLACK);
    for record in scene
        .paint_records()
        .filter(|record| visibility.show(record.layer))
    {
        let color = layer_color(record.layer);
        let rect = screen_rect(viewport, record_bounds(record));
        match record.value {
            RecordValue::Rectangle if rect.intersects(canvas) => {
                if record.layer == LayerKind::Pins {
                    painter.rect_filled(rect, 0.0, color);
                } else {
                    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, color), StrokeKind::Inside);
                }
            }
            RecordValue::LogicalSegment => {
                let [x0, y0, x1, y1] = record.coordinates.map(f64::from);
                painter.line_segment(
                    [
                        viewport.world_to_screen([x0, y0]),
                        viewport.world_to_screen([x1, y1]),
                    ],
                    Stroke::new(1.0, color),
                );
            }
            RecordValue::Label(_)
                if rect.intersects(canvas) && rect.width() >= 12.0 && rect.height() >= 12.0 =>
            {
                if let Some(label) = scene.record_label(record) {
                    painter.with_clip_rect(canvas.intersect(rect)).text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        crate::canvas::elide_label(label, rect.width(), true),
                        egui::FontId::proportional(12.0),
                        color,
                    );
                }
            }
            // Quantitative density needs a defined legend and units before painting.
            RecordValue::Rectangle | RecordValue::Label(_) | RecordValue::Density(_) => {}
        }
    }
    for record in scene
        .paint_records()
        .filter(|record| visibility.show(record.layer))
    {
        let Some(object) = record.object else {
            continue;
        };
        if matches!(
            record.value,
            RecordValue::Density(_) | RecordValue::Label(_)
        ) || !selected.contains(&ObjectRef {
            key: scene.key(),
            object,
        }) {
            continue;
        }
        if matches!(record.value, RecordValue::LogicalSegment) {
            let [x0, y0, x1, y1] = record.coordinates.map(f64::from);
            painter.line_segment(
                [
                    viewport.world_to_screen([x0, y0]),
                    viewport.world_to_screen([x1, y1]),
                ],
                Stroke::new(2.0, SELECTED),
            );
        } else {
            let rect = screen_rect(viewport, record_bounds(record)).expand(3.0);
            if rect.intersects(canvas) {
                painter.rect_stroke(rect, 0.0, Stroke::new(2.0, SELECTED), StrokeKind::Outside);
            }
        }
    }
}
