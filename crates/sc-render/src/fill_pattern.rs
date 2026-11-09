//! Fixed repeat textures: one 16 by 16 image per pattern and egui context.
use crate::{FillPattern, Viewport};
use egui::{Color32, Mesh, Painter, Pos2, TextureHandle};

const SIZE: usize = 16;
const PERIOD: f64 = 8.0;

/// Paint source edges and a clipped bounded fill with the same primitive path as scenes.
pub fn paint_geometry(
    painter: &Painter,
    viewport: &Viewport,
    source: egui::Rect,
    style: crate::GeometryStyle,
) {
    if !source.intersects(painter.clip_rect()) {
        return;
    }
    if style.fill != Color32::TRANSPARENT {
        painter.rect_filled(source.intersect(painter.clip_rect()), 0.0, style.fill);
    }
    paint(
        painter,
        viewport,
        source,
        style.pattern,
        style.pattern_color,
    );
    painter.rect_stroke(source, 0.0, style.stroke, egui::StrokeKind::Inside);
    if style.cut && source.width().min(source.height()) >= 5.0 {
        painter.line_segment([source.left_top(), source.right_bottom()], style.stroke);
        painter.line_segment([source.right_top(), source.left_bottom()], style.stroke);
    }
}

fn texture(painter: &Painter, pattern: FillPattern) -> TextureHandle {
    let id = egui::Id::unique(("layout-fill-pattern", pattern as u8));
    if let Some(texture) = painter
        .ctx()
        .data(|data| data.get_temp::<TextureHandle>(id))
    {
        return texture;
    }
    let mut pixels = Vec::with_capacity(SIZE * SIZE);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let on = match pattern {
                FillPattern::Horizontal => y < 2,
                FillPattern::Vertical => x < 2,
                FillPattern::Diagonal => (x + y) % SIZE < 2,
                FillPattern::ReverseDiagonal => (x + SIZE - y) % SIZE < 2,
                FillPattern::Dots => x < 3 && y < 3,
                FillPattern::Cross => x < 2 || y < 2,
                FillPattern::Solid => true,
                FillPattern::DotsDense => x % 4 < 2 && y % 4 < 2,
                FillPattern::DotsSparse => x < 2 && y < 2,
                FillPattern::DiagonalCross => (x + y) % SIZE < 2 || (x + SIZE - y) % SIZE < 2,
                FillPattern::None => false,
            };
            pixels.push(if on {
                Color32::WHITE
            } else {
                Color32::TRANSPARENT
            });
        }
    }
    let texture = painter.ctx().load_texture(
        "layout repeat pattern",
        egui::ColorImage::new([SIZE, SIZE], pixels),
        egui::TextureOptions::LINEAR_REPEAT,
    );
    painter
        .ctx()
        .data_mut(|data| data.insert_temp(id, texture.clone()));
    texture
}

/// Phase is evaluated in f64 before the bounded local rectangle enters the mesh.
/// One rectangle always costs four vertices and six indices, regardless of zoom.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn paint(
    painter: &Painter,
    viewport: &Viewport,
    source: egui::Rect,
    pattern: FillPattern,
    color: Color32,
) {
    if pattern == FillPattern::None || source.width().min(source.height()) < 3.0 {
        return;
    }
    let rect = source.intersect(painter.clip_rect());
    if !rect.is_positive() {
        return;
    }
    let texture = texture(painter, pattern);
    let uv = pattern_uv(viewport, rect);
    let mut mesh = Mesh::with_texture(texture.id());
    mesh.add_rect_with_uv(rect, uv, color);
    painter.add(mesh);
}

#[allow(clippy::cast_possible_truncation)]
fn pattern_uv(viewport: &Viewport, rect: egui::Rect) -> egui::Rect {
    let world = viewport.screen_to_world(rect.min);
    let scale = viewport.scale();
    let u = (world[0] * scale / PERIOD).rem_euclid(1.0);
    // The physical coordinate system is Y up. Screen V increases downward.
    let down = viewport.screen_to_world(rect.min + egui::vec2(0.0, 1.0))[1] < world[1];
    let v = ((if down { -world[1] } else { world[1] }) * scale / PERIOD).rem_euclid(1.0);
    egui::Rect::from_min_max(
        Pos2::new(u as f32, v as f32),
        Pos2::new(
            (u + f64::from(rect.width()) / PERIOD) as f32,
            (v + f64::from(rect.height()) / PERIOD) as f32,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_fill_has_constant_mesh_and_cached_texture() {
        let ctx = egui::Context::default();
        for (index, width) in [100.0, 100_000.0].into_iter().enumerate() {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint(
                    ui.painter(),
                    &Viewport::default(),
                    egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 100.0)),
                    FillPattern::Diagonal,
                    Color32::WHITE,
                );
            });
            let meshes: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Mesh(mesh) => Some(mesh),
                    _ => None,
                })
                .collect();
            assert_eq!(meshes.len(), 1);
            assert_eq!(meshes[0].vertices.len(), 4);
            assert_eq!(meshes[0].indices.len(), 6);
            assert!(output.textures_delta.set.len() <= 2);
            if index != 0 {
                assert!(
                    output.textures_delta.set.is_empty(),
                    "repeat textures must be reused on subsequent frames"
                );
            }
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn sibling_phase_matches_at_negative_and_far_coordinates_after_zoom() {
        for coordinate in [-2_000_000_000.0, -105.25, 2_000_000_000.0] {
            for zoom in [1.0, 1.3, 8.0] {
                let mut viewport = Viewport::physical();
                viewport.fit(
                    crate::Rect {
                        x: coordinate,
                        y: coordinate,
                        width: 1000.0,
                        height: 1000.0,
                    },
                    egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(500.0, 500.0)),
                );
                viewport.zoom_at(zoom, egui::pos2(150.0, 150.0));
                let left =
                    egui::Rect::from_min_max(egui::pos2(25.25, 30.0), egui::pos2(123.75, 90.0));
                let right =
                    egui::Rect::from_min_max(egui::pos2(123.75, 30.0), egui::pos2(220.0, 90.0));
                let a = pattern_uv(&viewport, left);
                let b = pattern_uv(&viewport, right);
                let phase = (a.max.x - b.min.x).rem_euclid(1.0);
                assert!(
                    phase.min(1.0 - phase) < 0.0001,
                    "sibling phase {coordinate} {zoom}: {a:?} {b:?}"
                );
                assert!((a.min.y - b.min.y).abs() < 0.0001);
                viewport.pan(egui::vec2(17.0, -13.0));
                let moved = pattern_uv(&viewport, left.translate(egui::vec2(17.0, -13.0)));
                assert!((a.min.x - moved.min.x).abs() < 0.0001);
                assert!((a.min.y - moved.min.y).abs() < 0.0001);
            }
        }
    }
}
