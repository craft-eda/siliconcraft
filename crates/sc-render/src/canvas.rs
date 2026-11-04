use crate::{Fixture, Object, ObjectId, ObjectKind, ObjectRole, Rect, RenderStyle, Viewport};
use egui::{Color32, Mesh, Painter, Pos2, Sense, Shape, Stroke, StrokeKind, Ui};

/// Visibility of illustrative geometry classes.
#[allow(clippy::struct_excessive_bools)] // Each field controls one independent canvas layer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerVisibility {
    pub cells: bool,
    pub macros: bool,
    pub ports: bool,
    pub rows: bool,
    pub boundaries: bool,
    pub voltage_areas: bool,
    pub bounds: bool,
    pub regions: bool,
    pub hard_keepouts: bool,
    pub soft_keepouts: bool,
    pub partial_keepouts: bool,
    pub routing_blockages: bool,
    pub flylines: bool,
    pub timing_path: bool,
}

impl Default for LayerVisibility {
    fn default() -> Self {
        Self {
            cells: true,
            macros: true,
            ports: true,
            rows: false,
            boundaries: true,
            voltage_areas: true,
            bounds: true,
            regions: true,
            hard_keepouts: true,
            soft_keepouts: true,
            partial_keepouts: true,
            routing_blockages: true,
            flylines: false,
            timing_path: true,
        }
    }
}

impl LayerVisibility {
    #[must_use]
    pub const fn show(self, kind: ObjectKind) -> bool {
        match kind {
            ObjectKind::Cell => self.cells,
            ObjectKind::Macro => self.macros,
            ObjectKind::Port => self.ports,
        }
    }
}

/// Active canvas pointer tool.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CanvasTool {
    #[default]
    Select,
    Pan,
    Zoom,
}

/// Input observed during the last canvas frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasResponse {
    pub picked: Option<ObjectId>,
    pub picked_many: Option<Vec<ObjectId>>,
    pub clear_selection: bool,
    pub pointer: Option<[f64; 2]>,
}

/// Draw the synthetic placed design and process canvas input.
pub fn draw_canvas(
    ui: &mut Ui,
    fixture: &Fixture,
    viewport: &mut Viewport,
    selected: Option<ObjectId>,
    visibility: &LayerVisibility,
) -> CanvasResponse {
    let selected = selected.as_slice();
    draw_canvas_with_tool(
        ui,
        fixture,
        viewport,
        selected,
        visibility,
        CanvasTool::Select,
    )
}

/// Draw the canvas with a selection set. A primary drag selects every intersecting visible object.
pub fn draw_canvas_selection(
    ui: &mut Ui,
    fixture: &Fixture,
    viewport: &mut Viewport,
    selected: &[ObjectId],
    visibility: &LayerVisibility,
) -> CanvasResponse {
    draw_canvas_with_tool(
        ui,
        fixture,
        viewport,
        selected,
        visibility,
        CanvasTool::Select,
    )
}

/// Draw the canvas with an active pointer tool and a selection set.
#[allow(clippy::too_many_lines)] // Input handling and painter order share the same frame state.
pub fn draw_canvas_with_tool(
    ui: &mut Ui,
    fixture: &Fixture,
    viewport: &mut Viewport,
    selected: &[ObjectId],
    visibility: &LayerVisibility,
    tool: CanvasTool,
) -> CanvasResponse {
    let (canvas, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let mut result = CanvasResponse::default();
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
    let marquee_id = response.id.with("marquee_origin");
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
                    let ids = fixture.pick_many(area, visibility);
                    result.clear_selection = ids.is_empty();
                    result.picked_many = Some(ids);
                }
                CanvasTool::Zoom => {
                    if area.width > 0.0 && area.height > 0.0 {
                        viewport.fit(area, canvas);
                    }
                }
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
                    result.picked = fixture.pick(world, visibility);
                    result.clear_selection = result.picked.is_none();
                }
                CanvasTool::Zoom => viewport.zoom_at(1.5, pointer),
                CanvasTool::Pan => {}
            }
        }
        if let Some(object) = fixture
            .pick(world, visibility)
            .and_then(|id| fixture.object(id))
        {
            response.clone().on_hover_text(format!(
                "{} / {}\n{}",
                object.parent, object.name, object.master
            ));
        }
    }

    let painter = ui.painter_at(canvas);
    let style = crate::style_for(ui.ctx());
    painter.rect_filled(canvas, 0.0, style.background);
    if visibility.boundaries {
        stroke_world_rect(
            &painter,
            viewport,
            fixture.bounds(),
            style.object(ObjectRole::Die).stroke.color,
            1.0,
        );
        stroke_world_rect(
            &painter,
            viewport,
            Rect {
                x: 82.0,
                y: 64.0,
                width: 840.0,
                height: 512.0,
            },
            style.object(ObjectRole::Core).stroke.color,
            1.0,
        );
    }
    draw_floorplan(&painter, viewport, visibility, &style);
    if visibility.rows && viewport.scale() * 1.15 >= 4.0 {
        draw_rows(&painter, viewport, &style);
    }
    if visibility.cells {
        draw_background_cells(&painter, fixture, viewport, canvas, &style);
    }
    for object in fixture.objects() {
        if visibility.show(object.kind) {
            paint_object(&painter, viewport, object, canvas, &style);
        }
    }
    if visibility.ports {
        draw_boundary_pins(&painter, viewport, &style);
    }
    if visibility.flylines {
        draw_flylines(&painter, fixture, viewport, &style);
    }
    if visibility.timing_path {
        draw_timing_path(&painter, fixture, viewport, &style);
    }
    for id in selected {
        if let Some(object) = fixture.object(*id)
            && visibility.show(object.kind)
        {
            let selected_rect = screen_rect(viewport, object.bounds).expand(3.0);
            if selected_rect.intersects(canvas) {
                painter.rect_stroke(
                    selected_rect,
                    0.0,
                    Stroke::new(2.0, style.object(ObjectRole::Selection).stroke.color),
                    StrokeKind::Outside,
                );
            }
        }
    }
    if primary_drag && let (Some(origin), Some(pointer)) = (marquee_origin, marquee_pointer) {
        let marquee = egui::Rect::from_two_pos(origin, pointer).intersect(canvas);
        painter.rect_stroke(
            marquee,
            0.0,
            Stroke::new(1.5, style.object(ObjectRole::Selection).stroke.color),
            StrokeKind::Inside,
        );
    }
    result
}

fn draw_floorplan(
    painter: &Painter,
    viewport: &Viewport,
    visibility: &LayerVisibility,
    style: &RenderStyle,
) {
    if visibility.voltage_areas {
        dotted_world_rect(
            painter,
            viewport,
            Rect {
                x: 390.0,
                y: 78.0,
                width: 282.0,
                height: 221.0,
            },
            style.object(ObjectRole::Voltage).stroke.color,
            3.0,
        );
    }
    if visibility.bounds {
        dotted_world_rect(
            painter,
            viewport,
            Rect {
                x: 389.0,
                y: 323.0,
                width: 281.0,
                height: 231.0,
            },
            style.object(ObjectRole::Bound).stroke.color,
            3.0,
        );
    }
    if visibility.regions {
        dotted_world_rect(
            painter,
            viewport,
            Rect {
                x: 97.0,
                y: 553.0,
                width: 802.0,
                height: 21.0,
            },
            style.object(ObjectRole::Region).stroke.color,
            3.0,
        );
    }
    if visibility.hard_keepouts {
        hatched_world_rect(
            painter,
            viewport,
            Rect {
                x: 342.0,
                y: 95.0,
                width: 31.0,
                height: 200.0,
            },
            style.object(ObjectRole::Hard).stroke.color,
            false,
        );
    }
    if visibility.soft_keepouts {
        hatched_world_rect(
            painter,
            viewport,
            Rect {
                x: 686.0,
                y: 324.0,
                width: 28.0,
                height: 173.0,
            },
            style.object(ObjectRole::Soft).stroke.color,
            true,
        );
    }
    if visibility.partial_keepouts {
        hatched_world_rect(
            painter,
            viewport,
            Rect {
                x: 419.0,
                y: 286.0,
                width: 202.0,
                height: 32.0,
            },
            style.object(ObjectRole::Partial).stroke.color,
            false,
        );
    }
    if visibility.routing_blockages {
        dotted_world_rect(
            painter,
            viewport,
            Rect {
                x: 773.0,
                y: 280.0,
                width: 102.0,
                height: 30.0,
            },
            style.object(ObjectRole::Route).stroke.color,
            1.0,
        );
    }
}

fn draw_rows(painter: &Painter, viewport: &Viewport, style: &RenderStyle) {
    for row in 0..342_u32 {
        let y = 65.0 + f64::from(row) * 1.49;
        let rect = screen_rect(
            viewport,
            Rect {
                x: 83.0,
                y,
                width: 838.0,
                height: 1.15,
            },
        );
        if rect.intersects(painter.clip_rect()) {
            painter.rect_stroke(
                rect,
                0.0,
                Stroke::new(1.0, style.object(ObjectRole::Row).stroke.color),
                StrokeKind::Inside,
            );
        }
    }
}

/// Use two-pixel coverage at fit scale to avoid row-pitch aliasing.
#[must_use]
pub(crate) fn density_bin_size(scale: f64, area: f32) -> f32 {
    if scale < 1.5 || area > 1_000_000.0 {
        2.0
    } else {
        1.0
    }
}

/// Elide the tail of reference names or the head of instance names.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Width is a bounded screen rectangle.
pub(crate) fn elide_label(value: &str, max_width: f32, from_start: bool) -> String {
    let max_chars = (max_width / 7.0).floor().max(0.0) as usize;
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= max_chars {
        return value.into();
    }
    if max_chars <= 3 {
        return String::new();
    }
    let keep = max_chars - 3;
    if from_start {
        format!(
            "...{}",
            chars[chars.len() - keep..].iter().collect::<String>()
        )
    } else {
        format!("{}...", chars[..keep].iter().collect::<String>())
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)] // Pixel bins are bounded by the canvas.
fn draw_background_cells(
    painter: &Painter,
    fixture: &Fixture,
    viewport: &Viewport,
    canvas: egui::Rect,
    style: &RenderStyle,
) {
    if viewport.scale() >= 3.0 {
        for cell in fixture.background_cells() {
            let rect = screen_rect(viewport, *cell);
            if rect.intersects(canvas) {
                painter.rect_stroke(
                    rect,
                    0.0,
                    Stroke::new(1.0, style.object(ObjectRole::Cell).stroke.color),
                    StrokeKind::Inside,
                );
            }
        }
        return;
    }
    // Compact subpixel cells into screen-pixel occupancy. This keeps the full-chip view dense
    // without adding one painter shape per synthetic cell.
    let bin = density_bin_size(viewport.scale(), canvas.width() * canvas.height());
    let columns = (canvas.width() / bin).ceil().max(0.0) as usize;
    let rows = (canvas.height() / bin).ceil().max(0.0) as usize;
    if columns == 0 || rows == 0 || columns.saturating_mul(rows) > 1_100_000 {
        return;
    }
    let mut occupancy = vec![false; columns * rows];
    for cell in fixture.background_cells() {
        let point = viewport.world_to_screen([cell.x, cell.y]);
        let x = ((point.x - canvas.left()) / bin).floor() as isize;
        let y = ((point.y - canvas.top()) / bin).floor() as isize;
        if x >= 0 && y >= 0 && (x as usize) < columns && (y as usize) < rows {
            occupancy[y as usize * columns + x as usize] = true;
        }
    }
    let mut mesh = Mesh::default();
    for row in 0..rows {
        let mut column = 0;
        while column < columns {
            if !occupancy[row * columns + column] {
                column += 1;
                continue;
            }
            let start = column;
            while column < columns && occupancy[row * columns + column] {
                column += 1;
            }
            mesh.add_colored_rect(
                egui::Rect::from_min_max(
                    Pos2::new(
                        canvas.left() + start as f32 * bin,
                        canvas.top() + row as f32 * bin,
                    ),
                    Pos2::new(
                        canvas.left() + column as f32 * bin,
                        canvas.top() + (row + 1) as f32 * bin,
                    ),
                ),
                style.object(ObjectRole::Cell).stroke.color,
            );
        }
    }
    painter.add(Shape::mesh(mesh));
}

fn paint_object(
    painter: &Painter,
    viewport: &Viewport,
    object: &Object,
    canvas: egui::Rect,
    style: &RenderStyle,
) {
    let rect = screen_rect(viewport, object.bounds);
    if !rect.intersects(canvas) {
        return;
    }
    match object.kind {
        ObjectKind::Cell => {
            if rect.width() < 1.5 || rect.height() < 1.5 {
                painter.rect_filled(
                    egui::Rect::from_center_size(rect.center(), egui::vec2(2.0, 2.0)),
                    0.0,
                    style.object(ObjectRole::Cell).stroke.color,
                );
            } else {
                painter.rect_stroke(
                    rect,
                    0.0,
                    Stroke::new(1.0, style.object(ObjectRole::Cell).stroke.color),
                    StrokeKind::Inside,
                );
            }
        }
        ObjectKind::Macro => {
            painter.rect_filled(rect, 0.0, style.background);
            if rect.width().min(rect.height()) >= 12.0 {
                stipple_rect(
                    painter,
                    viewport,
                    rect,
                    style.object(ObjectRole::Macro).stroke.color,
                );
            }
            painter.rect_stroke(
                rect,
                0.0,
                Stroke::new(1.0, style.object(ObjectRole::Macro).stroke.color),
                StrokeKind::Inside,
            );
            if rect.width() >= 64.0 && rect.height() >= 24.0 {
                let two_lines = rect.height() >= 70.0;
                let label_painter = painter.with_clip_rect(rect.shrink(6.0));
                let reference = elide_label(&object.master, rect.width() - 12.0, false);
                if two_lines {
                    let name = elide_label(&object.name, rect.width() - 12.0, true);
                    label_painter.text(
                        Pos2::new(rect.center().x, rect.top() + rect.height() * 0.24),
                        egui::Align2::CENTER_CENTER,
                        name,
                        egui::FontId::proportional(12.0),
                        style.object(ObjectRole::Macro).stroke.color,
                    );
                }
                label_painter.text(
                    Pos2::new(
                        rect.center().x,
                        rect.top() + rect.height() * if two_lines { 0.75 } else { 0.5 },
                    ),
                    egui::Align2::CENTER_CENTER,
                    reference,
                    egui::FontId::proportional(12.0),
                    style.object(ObjectRole::Macro).stroke.color,
                );
            }
            if rect.height() >= 20.0 {
                for pin in 1_u16..=8 {
                    let y = rect.top() + rect.height() * f32::from(pin) / 9.0;
                    painter.rect_filled(
                        egui::Rect::from_center_size(
                            Pos2::new(rect.left(), y),
                            egui::vec2(3.0, 3.0),
                        ),
                        0.0,
                        style.object(ObjectRole::Macro).stroke.color,
                    );
                    painter.rect_filled(
                        egui::Rect::from_center_size(
                            Pos2::new(rect.right(), y),
                            egui::vec2(3.0, 3.0),
                        ),
                        0.0,
                        style.object(ObjectRole::Macro).stroke.color,
                    );
                }
            }
        }
        ObjectKind::Port => {
            painter.rect_filled(rect, 0.0, style.object(ObjectRole::Macro).stroke.color);
        }
    }
}

fn draw_boundary_pins(painter: &Painter, viewport: &Viewport, style: &RenderStyle) {
    for i in 0..32_u32 {
        let fraction = f64::from(i) / 31.0;
        for point in [
            [65.0 + fraction * 870.0, 44.0],
            [65.0 + fraction * 870.0, 597.0],
            [65.0, 44.0 + fraction * 553.0],
            [935.0, 44.0 + fraction * 553.0],
        ] {
            let screen = viewport.world_to_screen(point);
            if painter.clip_rect().contains(screen) {
                painter.rect_filled(
                    egui::Rect::from_center_size(screen, egui::vec2(3.0, 3.0)),
                    0.0,
                    style.object(ObjectRole::Macro).stroke.color,
                );
            }
        }
    }
}

/// The seven mapped setup-path fixture cells, in timing order.
#[must_use]
pub(crate) fn timing_path_points(fixture: &Fixture) -> Vec<[f64; 2]> {
    (16..=22_u32)
        .filter_map(|id| fixture.object(ObjectId(id)))
        .map(|object| {
            [
                object.bounds.x + object.bounds.width / 2.0,
                object.bounds.y + object.bounds.height / 2.0,
            ]
        })
        .collect()
}

fn draw_timing_path(
    painter: &Painter,
    fixture: &Fixture,
    viewport: &Viewport,
    style: &RenderStyle,
) {
    let points: Vec<Pos2> = timing_path_points(fixture)
        .into_iter()
        .map(|world| viewport.world_to_screen(world))
        .collect();
    let color = style.object(ObjectRole::Timing).stroke.color;
    for segment in points.windows(2) {
        let [a, b] = [segment[0], segment[1]];
        painter.line_segment([a, b], Stroke::new(2.0, color));
        let vector = b - a;
        let length = vector.length();
        if length >= 40.0 {
            let direction = vector / length;
            let perpendicular = egui::vec2(-direction.y, direction.x);
            let middle = a + vector * 0.5;
            painter.line_segment(
                [middle - direction * 8.0 + perpendicular * 4.0, middle],
                Stroke::new(2.0, color),
            );
            painter.line_segment(
                [middle - direction * 8.0 - perpendicular * 4.0, middle],
                Stroke::new(2.0, color),
            );
        }
    }
    if let Some(start) = points.first() {
        painter.circle_stroke(*start, 3.5, Stroke::new(1.5, color));
    }
    if let Some(end) = points.last() {
        painter.circle_stroke(*end, 3.5, Stroke::new(1.5, color));
    }
}

fn draw_flylines(painter: &Painter, fixture: &Fixture, viewport: &Viewport, style: &RenderStyle) {
    let start = viewport.world_to_screen([505.0, 318.0]);
    for object in fixture
        .objects()
        .iter()
        .filter(|object| object.kind == ObjectKind::Macro)
    {
        let centre = viewport.world_to_screen([
            object.bounds.x + object.bounds.width / 2.0,
            object.bounds.y + object.bounds.height / 2.0,
        ]);
        painter.line_segment(
            [start, centre],
            Stroke::new(2.0, style.object(ObjectRole::Logical).stroke.color),
        );
        painter.circle_stroke(
            centre,
            3.5,
            Stroke::new(1.5, style.object(ObjectRole::Logical).stroke.color),
        );
    }
}

fn screen_rect(viewport: &Viewport, world: Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        viewport.world_to_screen([world.x, world.y]),
        viewport.world_to_screen([world.x + world.width, world.y + world.height]),
    )
}

fn stroke_world_rect(
    painter: &Painter,
    viewport: &Viewport,
    world: Rect,
    color: Color32,
    width: f32,
) {
    let rect = screen_rect(viewport, world);
    if rect.intersects(painter.clip_rect()) {
        painter.rect_stroke(rect, 0.0, Stroke::new(width, color), StrokeKind::Inside);
    }
}

fn dotted_world_rect(
    painter: &Painter,
    viewport: &Viewport,
    world: Rect,
    color: Color32,
    width: f32,
) {
    let rect = screen_rect(viewport, world);
    if !rect.intersects(painter.clip_rect()) {
        return;
    }
    for (start, end) in [
        (rect.left_top(), rect.right_top()),
        (rect.right_top(), rect.right_bottom()),
        (rect.right_bottom(), rect.left_bottom()),
        (rect.left_bottom(), rect.left_top()),
    ] {
        let vector = end - start;
        let length = vector.length();
        if length <= 0.0 {
            continue;
        }
        let direction = vector / length;
        let dot = width.max(1.0);
        let mut offset = 0.0;
        while offset < length {
            painter.line_segment(
                [
                    start + direction * offset,
                    start + direction * (offset + dot).min(length),
                ],
                Stroke::new(width, color),
            );
            offset += dot * 4.0;
        }
    }
}

fn hatched_world_rect(
    painter: &Painter,
    viewport: &Viewport,
    world: Rect,
    color: Color32,
    reverse: bool,
) {
    let rect = screen_rect(viewport, world);
    if !rect.intersects(painter.clip_rect()) {
        return;
    }
    crate::fill_pattern::paint(
        painter,
        viewport,
        rect,
        if reverse {
            crate::FillPattern::ReverseDiagonal
        } else {
            crate::FillPattern::Diagonal
        },
        color,
    );
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, color), StrokeKind::Inside);
}

fn stipple_rect(painter: &Painter, viewport: &Viewport, rect: egui::Rect, color: Color32) {
    crate::fill_pattern::paint(
        painter,
        viewport,
        rect,
        crate::FillPattern::Dots,
        color.gamma_multiply(0.55),
    );
}

#[cfg(test)]
pub(crate) use crate::style::test_tokens::{CELL, DIE, MACRO, ROW, SELECTED};
