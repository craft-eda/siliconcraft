use crate::{
    CanvasTool, InspectionOverlay, ObjectRole, Rect, RenderStyle, Scene, SceneVisibility, Viewport,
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

/// Draw an ordered cover of same-view regions.
pub fn draw_scene_cover(
    ui: &mut Ui,
    cover: &crate::SceneCover,
    viewport: &mut Viewport,
    selected: &[ObjectRef],
    visibility: &SceneVisibility,
    tool: CanvasTool,
) -> SceneResponse {
    draw_scene_inner(
        ui,
        None,
        Some(cover),
        viewport,
        selected,
        visibility,
        tool,
        None,
    )
}

/// Draw a same-view inspection overlay above a covered scene.
pub fn draw_scene_cover_with_overlay(
    ui: &mut Ui,
    cover: &crate::SceneCover,
    viewport: &mut Viewport,
    selected: &[ObjectRef],
    visibility: &SceneVisibility,
    tool: CanvasTool,
    overlay: Option<InspectionOverlay<'_>>,
) -> SceneResponse {
    draw_scene_inner(
        ui,
        None,
        Some(cover),
        viewport,
        selected,
        visibility,
        tool,
        overlay,
    )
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
    draw_scene_inner(
        ui,
        Some(scene),
        None,
        viewport,
        selected,
        visibility,
        tool,
        overlay,
    )
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one input frame serves both scene forms"
)]
fn draw_scene_inner(
    ui: &mut Ui,
    scene: Option<&Scene>,
    cover: Option<&crate::SceneCover>,
    viewport: &mut Viewport,
    selected: &[ObjectRef],
    visibility: &SceneVisibility,
    tool: CanvasTool,
    overlay: Option<InspectionOverlay<'_>>,
) -> SceneResponse {
    let key = scene
        .map(Scene::key)
        .or_else(|| cover.map(crate::SceneCover::key));
    let overlay = overlay.filter(|overlay| Some(overlay.key()) == key);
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
                    let ids = scene.map_or_else(
                        || cover.map_or_else(Vec::new, |cover| cover.pick_many(area, visibility)),
                        |scene| scene.pick_many(area, visibility),
                    );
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
                        .or_else(|| {
                            scene.and_then(|scene| {
                                scene.pick(world, 4.0 / viewport.scale(), visibility)
                            })
                        })
                        .or_else(|| {
                            cover.and_then(|cover| {
                                cover.pick(world, 4.0 / viewport.scale(), visibility)
                            })
                        });
                    result.clear_selection = result.picked.is_none();
                }
                CanvasTool::Zoom => viewport.zoom_at(1.5, pointer),
                CanvasTool::Pan => {}
            }
        }
    }
    let painter = ui.painter_at(canvas);
    let style = crate::style_for(ui.ctx());
    if let Some(scene) = scene {
        paint_scene(&painter, scene, viewport, selected, visibility, &style);
    } else if let Some(cover) = cover {
        paint_cover(&painter, cover, viewport, selected, visibility, &style);
    }
    if let Some(overlay) = overlay {
        paint_overlay(&painter, overlay, viewport, selected, visibility, &style);
    }
    if primary_drag && let (Some(origin), Some(pointer)) = (marquee_origin, marquee_pointer) {
        painter.rect_stroke(
            egui::Rect::from_two_pos(origin, pointer).intersect(canvas),
            0.0,
            Stroke::new(1.5, style.object(ObjectRole::Selection).stroke.color),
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
    style: &RenderStyle,
) {
    for (record, _) in overlay
        .records()
        .filter(|(record, source)| overlay.visible(record, *source, visibility))
    {
        if record.value == RecordValue::LogicalSegment {
            let [x0, y0, x1, y1] = record.coordinates.map(f64::from);
            painter.line_segment(
                [
                    viewport.world_to_screen([x0, y0]),
                    viewport.world_to_screen([x1, y1]),
                ],
                style.category(LayerKind::LogicalConnections).stroke,
            );
        } else {
            let rect = screen_rect(viewport, record_bounds(&record));
            if rect.intersects(painter.clip_rect()) {
                painter.rect_stroke(
                    rect.expand(2.0),
                    0.0,
                    Stroke::new(1.5, style.object(ObjectRole::Macro).stroke.color),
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
                        Stroke::new(2.0, style.object(ObjectRole::Selection).stroke.color),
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

fn paint_scene(
    painter: &Painter,
    scene: &Scene,
    viewport: &Viewport,
    selected: &[ObjectRef],
    visibility: &SceneVisibility,
    style: &RenderStyle,
) {
    let canvas = painter.clip_rect();
    painter.rect_filled(canvas, 0.0, style.background);
    paint_scene_content(painter, scene, viewport, visibility, style);
    paint_selection(painter, scene, viewport, selected, visibility, style);
}

fn paint_scene_content(
    painter: &Painter,
    scene: &Scene,
    viewport: &Viewport,
    visibility: &SceneVisibility,
    style: &RenderStyle,
) {
    let canvas = painter.clip_rect();
    for record in scene
        .paint_records()
        .filter(|record| visibility.show_record(record))
    {
        // Coarse objectless pin, row and instance rectangles are bounding unions, not
        // source shapes or pin categories. Their outlines/fills are misleading.
        if scene.lod() < 2
            && record.object.is_none()
            && matches!(
                record.layer,
                LayerKind::Pins | LayerKind::Rows | LayerKind::Instances
            )
            && record.value.is_rectangle()
        {
            continue;
        }
        let mut geometry = record
            .technology_layer()
            .map_or_else(|| style.category(record.layer), |id| style.technology(id));
        let color = geometry.stroke.color;
        let rect = screen_rect(viewport, record_bounds(record));
        match record.value {
            RecordValue::Rectangle
            | RecordValue::LayerRectangle(_)
            | RecordValue::ViaRectangle { .. }
                if rect.intersects(canvas) =>
            {
                if !geometry.cut && matches!(record.layer, LayerKind::Pins | LayerKind::PowerPins) {
                    if record.layer == LayerKind::PowerPins {
                        geometry.fill = color.gamma_multiply(0.28);
                        geometry.pattern = crate::FillPattern::Horizontal;
                        geometry.stroke.width = 1.5;
                    } else {
                        geometry.fill = color.gamma_multiply(0.62);
                        geometry.pattern = crate::FillPattern::None;
                    }
                } else if !geometry.cut && record.layer == LayerKind::CellObstructions {
                    geometry.fill = color.gamma_multiply(0.08);
                    geometry.pattern = crate::FillPattern::Cross;
                }
                // Source bounds are preserved by the protocol. Only the painter is clipped.
                crate::paint_geometry(painter, viewport, rect, geometry);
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
                    let size = if rect.height() < 20.0 {
                        12.0
                    } else if rect.height() < 28.0 {
                        13.0
                    } else {
                        15.0
                    };
                    let galley = fit_label(
                        painter,
                        label,
                        rect.width() - 4.0,
                        egui::FontId::proportional(size),
                        color,
                    );
                    if galley.size().x > rect.width() - 4.0 || galley.size().y > rect.height() {
                        continue;
                    }
                    let position = rect.center() - galley.size() * 0.5;
                    painter
                        .with_clip_rect(canvas.intersect(rect))
                        .galley(position, galley, color);
                }
            }
            // Quantitative density needs a defined legend and units before painting.
            RecordValue::Rectangle
            | RecordValue::LayerRectangle(_)
            | RecordValue::ViaRectangle { .. }
            | RecordValue::Label(_)
            | RecordValue::Density(_) => {}
        }
    }
}

fn paint_selection(
    painter: &Painter,
    scene: &Scene,
    viewport: &Viewport,
    selected: &[ObjectRef],
    visibility: &SceneVisibility,
    style: &RenderStyle,
) {
    let canvas = painter.clip_rect();
    if selected.is_empty() {
        return;
    }
    for record in scene
        .paint_records()
        .filter(|record| visibility.show_record(record))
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
                Stroke::new(2.0, style.object(ObjectRole::Selection).stroke.color),
            );
        } else {
            let rect = screen_rect(viewport, record_bounds(record)).expand(3.0);
            if rect.intersects(canvas) {
                painter.rect_stroke(
                    rect,
                    0.0,
                    Stroke::new(2.0, style.object(ObjectRole::Selection).stroke.color),
                    StrokeKind::Outside,
                );
            }
        }
    }
}

fn paint_cover(
    painter: &Painter,
    cover: &crate::SceneCover,
    viewport: &Viewport,
    selected: &[ObjectRef],
    visibility: &SceneVisibility,
    style: &RenderStyle,
) {
    painter.rect_filled(painter.clip_rect(), 0.0, style.background);
    for layer in crate::scene::LAYERS {
        if !visibility.show(layer) {
            continue;
        }
        let mut only = visibility.clone();
        for other in crate::scene::LAYERS {
            only.set(other, other == layer && visibility.show(other));
        }
        for region in cover
            .regions()
            .iter()
            .filter(|region| region.layer == layer)
        {
            let clip = screen_rect(viewport, region.clip).intersect(painter.clip_rect());
            if clip.is_positive() {
                paint_scene_content(
                    &painter.with_clip_rect(clip),
                    &region.scene,
                    viewport,
                    &only,
                    style,
                );
            }
        }
    }
    // Source bounds can extend outside a tile, including the expanded selection stroke.
    // Draw each distinct source shape once on the canvas rather than clipping its highlight.
    let mut seen = std::collections::BTreeSet::new();
    for region in cover.regions() {
        for record in region
            .scene
            .paint_records()
            .filter(|record| record.layer == region.layer)
        {
            let Some(object) = record.object else {
                continue;
            };
            if !visibility.show_record(record)
                || !selected.contains(&ObjectRef {
                    key: cover.key(),
                    object,
                })
                || matches!(
                    record.value,
                    RecordValue::Density(_) | RecordValue::Label(_)
                )
                || !seen.insert((record.layer, object, record.coordinates))
            {
                continue;
            }
            if matches!(record.value, RecordValue::LogicalSegment) {
                let [x0, y0, x1, y1] = record.coordinates.map(f64::from);
                painter.line_segment(
                    [
                        viewport.world_to_screen([x0, y0]),
                        viewport.world_to_screen([x1, y1]),
                    ],
                    Stroke::new(2.0, style.object(ObjectRole::Selection).stroke.color),
                );
            } else {
                let rect = screen_rect(viewport, record_bounds(record)).expand(3.0);
                if rect.intersects(painter.clip_rect()) {
                    painter.rect_stroke(
                        rect,
                        0.0,
                        Stroke::new(2.0, style.object(ObjectRole::Selection).stroke.color),
                        StrokeKind::Outside,
                    );
                }
            }
        }
    }
}

fn fit_label(
    painter: &Painter,
    label: &str,
    width: f32,
    font: egui::FontId,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    let job = egui::text::LayoutJob::simple_singleline(label.into(), font.clone(), color);
    let full = painter.layout_job(job);
    if full.size().x <= width {
        return full;
    }
    // Egui elides at the end. Retain the source suffix using the already measured
    // glyph advances, then lay out that one candidate with a hard width bound.
    let ellipsis = painter.fonts_mut(|fonts| fonts.glyph_width(&font, '…'));
    let mut used = ellipsis + 2.0;
    let count = full
        .rows
        .iter()
        .rev()
        .flat_map(|row| row.glyphs.iter().rev())
        .take_while(|glyph| {
            used += glyph.advance_width;
            used <= width
        })
        .count();
    let first = full.rows.iter().map(|row| row.glyphs.len()).sum::<usize>() - count;
    // Continuation glyphs can have zero advance. Never begin inside their
    // extended grapheme cluster, even when only the continuation would fit.
    let first = egui::epaint::text::grapheme::ceil_boundary(label, egui::text::CharIndex(first));
    let start = label
        .char_indices()
        .nth(first.0)
        .map_or(label.len(), |(index, _)| index);
    let text = format!("…{}", &label[start..]);
    let mut job = egui::text::LayoutJob::simple_singleline(text, font.clone(), color);
    job.wrap = egui::text::TextWrapping {
        max_width: width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: None,
    };
    let shortened = painter.layout_job(job);
    if shortened.elided {
        // Reshaping a suffix can change its width. Do not paint a truncated
        // prefix that would misrepresent the source name's ending.
        painter.layout_no_wrap("…".into(), font, color)
    } else {
        shortened
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn complete_labels_keep_exact_measured_width_at_each_font() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for size in [12.0, 13.0, 15.0] {
                let font = egui::FontId::proportional(size);
                let name = "design/instance_123";
                let measured =
                    ui.painter()
                        .layout_no_wrap(name.into(), font.clone(), Color32::WHITE);
                let fitted = fit_label(ui.painter(), name, measured.size().x, font, Color32::WHITE);
                assert_eq!(fitted.job.text, name);
                assert_eq!(fitted.size(), measured.size());
            }
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn shortened_label_does_not_detach_a_combining_accent() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            for size in [12.0, 13.0, 15.0] {
                let font = egui::FontId::proportional(size);
                let full = painter.layout_no_wrap(
                    "hierarchy/e\u{301}".into(),
                    font.clone(),
                    Color32::WHITE,
                );
                let glyphs = &full.rows[0].glyphs;
                let base = &glyphs[glyphs.len() - 2];
                assert_eq!(base.chr, 'e');
                assert_eq!(glyphs.last().map(|glyph| glyph.chr), Some('\u{301}'));
                assert!(
                    glyphs
                        .last()
                        .is_some_and(|glyph| glyph.advance_width.abs() < f32::EPSILON)
                );
                let ellipsis = painter.fonts_mut(|fonts| fonts.glyph_width(&font, '…'));
                let width = ellipsis + 2.0 + base.advance_width * 0.5;
                let fitted = fit_label(painter, "hierarchy/e\u{301}", width, font, Color32::WHITE);
                assert_eq!(
                    fitted.job.text, "…",
                    "the base and accent do not fit together"
                );
            }
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn shortened_labels_keep_ligature_and_emoji_suffixes() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter();
            for size in [12.0, 13.0, 15.0] {
                for (name, cluster) in [
                    ("hierarchy/ffi", "i"),
                    ("hierarchy/👍🏽", "👍🏽"),
                    ("hierarchy/👨\u{200d}👩\u{200d}👧", "👨\u{200d}👩\u{200d}👧"),
                ] {
                    for width in 12_u16..100 {
                        let fitted = fit_label(
                            painter,
                            name,
                            f32::from(width),
                            egui::FontId::proportional(size),
                            Color32::WHITE,
                        );
                        let rendered: String = fitted
                            .rows
                            .iter()
                            .flat_map(|row| row.glyphs.iter().map(|glyph| glyph.chr))
                            .collect();
                        let suffix = rendered.trim_start_matches('…');
                        assert!(name.ends_with(suffix), "{name} width {width}: {rendered:?}");
                        assert!(
                            suffix.is_empty()
                                || suffix.starts_with(|c: char| c.is_ascii())
                                || suffix == cluster,
                            "detached cluster for {name} width {width}: {rendered:?}"
                        );
                    }
                }
            }
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn shortened_label_uses_only_ellipsis_when_suffix_reshaping_overflows() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for size in [12.0, 13.0, 15.0] {
                let font = egui::FontId::proportional(size);
                let width = ui.painter().fonts_mut(|fonts| {
                    fonts.glyph_width(&font, '…') + fonts.glyph_width(&font, 'i')
                }) + 2.0;
                let fitted = fit_label(ui.painter(), "hierarchy/ffi", width, font, Color32::WHITE);
                assert_eq!(fitted.job.text, "…");
                assert!(!fitted.elided);
            }
        });
        output.drop_without_applying_deltas();
    }
}
