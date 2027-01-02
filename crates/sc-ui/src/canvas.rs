//! The layout canvas: the tile pyramid drawn with wgpu, the camera, picking, the net overlay and
//! the state of the connection.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "screen points and DBU between f32 and f64 are far below the precision limits; counts are small"
)]

use std::time::Duration;

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use sc_render::{ObjectRole, style_for};
use std::collections::HashMap;

use sc_tiles::{Kind, Layer};

use crate::app::Tool;
use crate::model::Connected;
use crate::session::Link;
use crate::tiles::gpu::{TileCallback, placement_styles};
use crate::tiles::{Camera, Plan, pick};

/// A world point on the screen in points, in f64: at 1000 points per DBU a die edge is about
/// 1e8 points away, which an f32 `Pos2` would not hold to a point.
pub(crate) fn screen_point(rect: Rect, cam: &Camera, w: [f64; 2]) -> [f64; 2] {
    [
        f64::from(rect.center().x) + (w[0] - cam.center[0]) * cam.scale,
        f64::from(rect.center().y) - (w[1] - cam.center[1]) * cam.scale,
    ]
}

/// How far past the canvas a shape is kept when it is clipped, in points: the strokes and the
/// expanded outlines stay whole at the border, and what lies outside is clipped by the painter.
const CLIP_MARGIN: f64 = 16.0;

/// The canvas and the margin around it as `[x0, y0, x1, y1]` in f64 points.
fn clip_box(rect: Rect) -> [f64; 4] {
    [
        f64::from(rect.min.x) - CLIP_MARGIN,
        f64::from(rect.min.y) - CLIP_MARGIN,
        f64::from(rect.max.x) + CLIP_MARGIN,
        f64::from(rect.max.y) + CLIP_MARGIN,
    ]
}

/// The part of the f64 box `b` (`[x0, y0, x1, y1]`) inside the canvas and its margin, as an f32
/// rectangle; `None` when nothing of it is inside.
fn visible(b: [f64; 4], rect: Rect) -> Option<Rect> {
    let k = clip_box(rect);
    let (x0, y0, x1, y1) = (
        b[0].max(k[0]),
        b[1].max(k[1]),
        b[2].min(k[2]),
        b[3].min(k[3]),
    );
    (x0 <= x1 && y0 <= y1).then(|| {
        Rect::from_min_max(
            Pos2::new(x0 as f32, y0 as f32),
            Pos2::new(x1 as f32, y1 as f32),
        )
    })
}

/// The segment `a` to `b` (f64 points) clipped to the canvas and its margin (Liang-Barsky), in
/// f32; `None` when it lies outside.
#[allow(
    clippy::many_single_char_names,
    reason = "the Liang-Barsky terms: a, b the ends, d the step, k the box, t the parameter"
)]
fn clip_segment(a: [f64; 2], b: [f64; 2], rect: Rect) -> Option<[Pos2; 2]> {
    let (t0, t1) = clip_params(a, b, rect)?;
    let d = [b[0] - a[0], b[1] - a[1]];
    let at = |t: f64| Pos2::new((a[0] + t * d[0]) as f32, (a[1] + t * d[1]) as f32);
    Some([at(t0), at(t1)])
}

/// The sides of the die box `die` (DBU) on the canvas `rect`, in points: the parts inside the
/// canvas and its margin. The window and the headless picture draw these.
pub(crate) fn die_sides(die: [f64; 4], cam: &Camera, rect: Rect) -> Vec<[Pos2; 2]> {
    let corners = [
        [die[0], die[1]],
        [die[2], die[1]],
        [die[2], die[3]],
        [die[0], die[3]],
    ]
    .map(|p| screen_point(rect, cam, p));
    (0..4)
        .filter_map(|i| clip_segment(corners[i], corners[(i + 1) % 4], rect))
        .collect()
}

/// The parameters `(t0, t1)` in `[0, 1]` of the part of the segment `a` to `b` inside the canvas
/// and its margin; `None` when it lies outside.
#[allow(
    clippy::many_single_char_names,
    reason = "the Liang-Barsky terms: a, b the ends, d the step, k the box, t the parameter"
)]
fn clip_params(a: [f64; 2], b: [f64; 2], rect: Rect) -> Option<(f64, f64)> {
    let k = clip_box(rect);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    let d = [b[0] - a[0], b[1] - a[1]];
    for (p, q) in [
        (-d[0], a[0] - k[0]),
        (d[0], k[2] - a[0]),
        (-d[1], a[1] - k[1]),
        (d[1], k[3] - a[1]),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
        }
    }
    (t0 <= t1).then_some((t0, t1))
}

pub(crate) fn to_world(rect: Rect, cam: &Camera, p: Pos2) -> [f64; 2] {
    [
        cam.center[0] + f64::from(p.x - rect.center().x) / cam.scale,
        cam.center[1] - f64::from(p.y - rect.center().y) / cam.scale,
    ]
}

/// The camera that shows the whole die with a margin.
#[must_use]
pub fn fit_camera(die: [f64; 4], view_pts: Vec2) -> Camera {
    let (w, h) = (die[2] - die[0], die[3] - die[1]);
    let scale = (f64::from(view_pts.x) / w.max(1.0)).min(f64::from(view_pts.y) / h.max(1.0)) * 0.95;
    Camera {
        center: [f64::midpoint(die[0], die[2]), f64::midpoint(die[1], die[3])],
        scale,
    }
}

/// The most the camera zooms in: one DBU is this many screen points.
pub const MAX_POINTS_PER_DBU: f64 = 1000.0;

/// The camera scale (points per DBU) limited to half the fit scale below and
/// `MAX_POINTS_PER_DBU` above. `max` then `min` never panics, whatever the two limits are.
#[must_use]
pub fn clamp_scale(scale: f64, fit_scale: f64) -> f64 {
    scale.max(fit_scale * 0.5).min(MAX_POINTS_PER_DBU)
}

/// The zoom as shown in the status bar: 100% is the whole die fitting the canvas, 1600% is 16
/// times closer. Whole percent from 10%, one decimal below.
#[must_use]
pub fn zoom_text(scale: f64, fit_scale: f64) -> String {
    if fit_scale.is_nan() || fit_scale <= 0.0 || !scale.is_finite() {
        return "-".to_owned();
    }
    let pct = scale / fit_scale * 100.0;
    // One decimal below 10%, judged after rounding to it (9.96% shows as 10%).
    if (pct * 10.0).round() / 10.0 >= 10.0 {
        format!("{pct:.0}%")
    } else {
        format!("{pct:.1}%")
    }
}

/// Escape brings back the state before a solo, unless a text field has the keyboard or has just
/// had it (the Escape was for the field, which clears itself with it).
#[allow(
    clippy::fn_params_excessive_bools,
    reason = "four facts of one frame, named at the call"
)]
fn escape_ends_solo(solo: bool, typing: bool, escape: bool, filter_had_focus: bool) -> bool {
    solo && escape && !typing && !filter_had_focus
}

/// The digit key pressed in `events` without a modifier or with Alone Alt (a solo) and not as a key
/// repeat: 1 to 9, and 10 for `0`. Holding a key sends repeats, which must not flip the layers again.
fn digit_in(events: &[egui::Event]) -> Option<(u8, bool)> {
    use egui::Key::{Num0, Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9};
    let keys = [Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9, Num0];
    events.iter().find_map(|e| match e {
        egui::Event::Key {
            key,
            pressed: true,
            repeat: false,
            modifiers,
            ..
        } if modifiers.is_none() || *modifiers == egui::Modifiers::ALT => keys
            .iter()
            .position(|k| k == key)
            .map(|i| (i as u8 + 1, modifiers.alt)),
        _ => None,
    })
}

/// The mouse buttons that are held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Buttons {
    primary: bool,
    middle: bool,
    secondary: bool,
}

/// What a drag on the canvas does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drag {
    /// Moves the view.
    Pan,
    /// Draws the rectangle of the zoom tool.
    ZoomRect,
    /// Nothing.
    None,
}

/// What a drag does in `tool` with the buttons `b` held: the middle button pans in every tool;
/// the primary button pans with the select and pan tools, draws a rectangle with the zoom tool
/// and does nothing with the ruler tool (a ruler is made by clicks); the secondary button pans with the select and pan tools.
fn drag_action(tool: Tool, b: Buttons) -> Drag {
    if b.middle {
        return Drag::Pan;
    }
    let pans = matches!(tool, Tool::Pan | Tool::Select | Tool::SelectHierarchy);
    if b.primary {
        return match tool {
            Tool::Select | Tool::SelectHierarchy | Tool::Pan => Drag::Pan,
            Tool::Ruler => Drag::None,
            Tool::Zoom => Drag::ZoomRect,
        };
    }
    if b.secondary && pans {
        Drag::Pan
    } else {
        Drag::None
    }
}

/// The wheel delta that zooms. egui turns Shift plus the wheel into a horizontal scroll (the
/// delta is in `x`, or `y` is zero), and Shift keeps a ruler level, so with Shift held the
/// delta that is not zero counts: `y`, else `x`. Without Shift a horizontal scroll is not a zoom.
/// A pinch is a separate delta and is not touched.
fn wheel_zoom_delta(raw: Vec2, modifiers: egui::Modifiers) -> f32 {
    if modifiers.shift && raw.y == 0.0 {
        raw.x
    } else {
        raw.y
    }
}

/// A drag shorter than this many points is a click.
const CLICK_DRAG_POINTS: f32 = 4.0;

/// True when a drag from `a` to `b` is a click: it moved less than [`CLICK_DRAG_POINTS`].
fn small_drag(a: Pos2, b: Pos2) -> bool {
    (b - a).length() < CLICK_DRAG_POINTS
}

/// `cam` zoomed by `factor` about the screen point `at` of the canvas `rect`, the scale limited
/// by [`clamp_scale`]; the world point under `at` stays there.
fn zoom_about(cam: &Camera, rect: Rect, factor: f64, at: Pos2, fit_scale: f64) -> Camera {
    let before = to_world(rect, cam, at);
    // `max` then `min` never panics, whatever the two limits are.
    let mut out = *cam;
    out.scale = clamp_scale(cam.scale * factor, fit_scale);
    let after = to_world(rect, &out, at);
    out.center[0] += before[0] - after[0];
    out.center[1] += before[1] - after[1];
    out
}

/// The camera after the zoom tool is released: a drag from `a` to `b` (screen points) fits the
/// view to the dragged rectangle, the larger side of it (against the canvas) touching the edge
/// and the rectangle centred; a click, or a drag under four points, zooms 2x in at `a`, or out
/// when `out` is set.
fn zoom_release(cam: &Camera, rect: Rect, a: Pos2, b: Pos2, out: bool, fit_scale: f64) -> Camera {
    if small_drag(a, b) {
        return zoom_about(cam, rect, if out { 0.5 } else { 2.0 }, a, fit_scale);
    }
    let (wa, wb) = (to_world(rect, cam, a), to_world(rect, cam, b));
    let (w, h) = ((wb[0] - wa[0]).abs(), (wb[1] - wa[1]).abs());
    let scale = (f64::from(rect.width()) / w.max(f64::MIN_POSITIVE))
        .min(f64::from(rect.height()) / h.max(f64::MIN_POSITIVE));
    Camera {
        center: [f64::midpoint(wa[0], wb[0]), f64::midpoint(wa[1], wb[1])],
        scale: clamp_scale(scale, fit_scale),
    }
}

/// True when `events` have the key that shows or hides the rulers along the canvas: Command+R
/// (Control+R where there is no Command key), not as a key repeat and without Shift or Alt.
fn view_rulers_toggle_in(events: &[egui::Event]) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            egui::Event::Key {
                key: egui::Key::R,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } if modifiers.command && !modifiers.shift && !modifiers.alt
        )
    })
}

/// Marks a snap target: a square at a corner, a diamond at a centre, a short bar along an edge.
fn draw_snap_marker(
    painter: &egui::Painter,
    rect: Rect,
    cam: &Camera,
    s: crate::snap::Snap,
    color: Color32,
) {
    use crate::snap::SnapKind;
    let p = screen_point(rect, cam, s.at);
    if !rect
        .expand(CLIP_MARGIN as f32)
        .contains(Pos2::new(p[0] as f32, p[1] as f32))
    {
        return;
    }
    let c = Pos2::new(p[0] as f32, p[1] as f32);
    let stroke = Stroke::new(1.5, color);
    match s.kind {
        SnapKind::Corner => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(9.0)),
                0.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        SnapKind::Centre => {
            let r = 5.5;
            painter.add(egui::Shape::closed_line(
                vec![
                    c + Vec2::new(0.0, -r),
                    c + Vec2::new(r, 0.0),
                    c + Vec2::new(0.0, r),
                    c + Vec2::new(-r, 0.0),
                ],
                stroke,
            ));
        }
        SnapKind::Edge { horizontal } => {
            let half = if horizontal {
                Vec2::new(7.0, 0.0)
            } else {
                Vec2::new(0.0, 7.0)
            };
            painter.line_segment([c - half, c + half], Stroke::new(3.0, color));
        }
    }
}

/// Draws the rulers along the top and the left edge of the canvas `rect` inside `full`: the
/// ticks and the labels in micrometres in die coordinates, a marker at the pointer, and the unit
/// in the corner. Positions come from the f64 camera, so they are right at 1000 points per DBU.
fn draw_view_rulers(
    ui: &egui::Ui,
    full: Rect,
    rect: Rect,
    c: &Connected,
    st: &sc_render::RenderStyle,
) {
    let painter = ui.painter_at(full);
    let ink = st.object(ObjectRole::Text).stroke.color;
    let line = st.object(ObjectRole::Die).stroke.color;
    let mark = st.object(ObjectRole::Ruler).stroke.color;
    let t = crate::vruler::THICKNESS;
    let dbu = c.core.meta().dbu_per_micron;
    let top = Rect::from_min_max(
        Pos2::new(full.min.x + t, full.min.y),
        Pos2::new(full.max.x, full.min.y + t),
    );
    let left = Rect::from_min_max(
        Pos2::new(full.min.x, full.min.y + t),
        Pos2::new(full.min.x + t, full.max.y),
    );
    let corner = Rect::from_min_size(full.min, Vec2::splat(t));
    for r in [top, left, corner] {
        painter.rect_filled(r, 0.0, st.background);
    }
    painter.line_segment(
        [
            Pos2::new(full.min.x, full.min.y + t),
            Pos2::new(full.max.x, full.min.y + t),
        ],
        Stroke::new(1.0, line),
    );
    painter.line_segment(
        [
            Pos2::new(full.min.x + t, full.min.y),
            Pos2::new(full.min.x + t, full.max.y),
        ],
        Stroke::new(1.0, line),
    );
    let font = FontId::monospace(9.5);
    painter.text(
        corner.center(),
        Align2::CENTER_CENTER,
        crate::vruler::unit_label(dbu),
        font.clone(),
        ink,
    );
    // Horizontal: position along x from the left edge of the canvas; the world x there.
    let wx = to_world(rect, &c.cam, rect.left_top())[0];
    for tick in crate::vruler::ticks(wx, c.cam.scale, false, f64::from(rect.width()), dbu) {
        let x = rect.min.x + tick.pos as f32;
        let h = if tick.major { t * 0.7 } else { t * 0.3 };
        painter.line_segment(
            [Pos2::new(x, top.max.y - h), Pos2::new(x, top.max.y)],
            Stroke::new(1.0, ink),
        );
        if let Some(label) = tick.label {
            painter.text(
                Pos2::new(x + 2.0, top.min.y + 1.0),
                Align2::LEFT_TOP,
                label,
                font.clone(),
                ink,
            );
        }
    }
    // Vertical: position along y from the top edge; the world y there falls as it grows. The
    // labels are turned to read upwards.
    let wy = to_world(rect, &c.cam, rect.left_top())[1];
    for tick in crate::vruler::ticks(wy, c.cam.scale, true, f64::from(rect.height()), dbu) {
        let y = rect.min.y + tick.pos as f32;
        let h = if tick.major { t * 0.7 } else { t * 0.3 };
        painter.line_segment(
            [Pos2::new(left.max.x - h, y), Pos2::new(left.max.x, y)],
            Stroke::new(1.0, ink),
        );
        if let Some(label) = tick.label {
            let galley = painter.layout_no_wrap(label, font.clone(), ink);
            let at = Pos2::new(left.min.x + 1.0, y - 2.0);
            painter.add(
                egui::epaint::TextShape::new(at, galley, ink)
                    .with_angle_and_anchor(-std::f32::consts::FRAC_PI_2, Align2::LEFT_TOP),
            );
        }
    }
    // The pointer, as a thin line across each ruler.
    if let Some(p) = ui
        .input(|i| i.pointer.latest_pos())
        .filter(|p| rect.contains(*p))
    {
        painter.line_segment(
            [Pos2::new(p.x, top.min.y), Pos2::new(p.x, top.max.y)],
            Stroke::new(1.5, mark),
        );
        painter.line_segment(
            [Pos2::new(left.min.x, p.y), Pos2::new(left.max.x, p.y)],
            Stroke::new(1.5, mark),
        );
    }
}

/// True when the live ruler is dropped: another tool is taken, or `Esc` is pressed while no text
/// field has the keyboard. The fixed rulers stay either way.
fn live_ruler_ends(tool: Tool, esc: bool, typing: bool) -> bool {
    tool != Tool::Ruler || (esc && !typing)
}

/// Draws every ruler: the line, ticks at a nice step, caps at the ends and the label at the
/// middle of the part on screen. Everything is clipped in f64 first.
#[allow(
    clippy::many_single_char_names,
    reason = "c is the connection, a and b the ends, d the step, n the normal, t the parameter"
)]
fn draw_rulers(painter: &egui::Painter, rect: Rect, c: &Connected, color: Color32, back: Color32) {
    let dbu = c.core.meta().dbu_per_micron;
    let step = crate::ruler::tick_step(c.cam.scale, dbu);
    let stroke = Stroke::new(1.5, color);
    let totals = c.rulers.totals();
    for (n, r) in c.rulers.all().enumerate() {
        let a = screen_point(rect, &c.cam, r.a);
        let b = screen_point(rect, &c.cam, r.b);
        let Some((t0, t1)) = clip_params(a, b, rect) else {
            continue;
        };
        let d = [b[0] - a[0], b[1] - a[1]];
        let at = |t: f64| [a[0] + t * d[0], a[1] + t * d[1]];
        let pos = |p: [f64; 2]| Pos2::new(p[0] as f32, p[1] as f32);
        painter.line_segment([pos(at(t0)), pos(at(t1))], stroke);
        let len = d[0].hypot(d[1]);
        if len > 0.0 {
            let n = [-d[1] / len, d[0] / len];
            let cross = |t: f64, half: f64| {
                let p = at(t);
                painter.line_segment(
                    [
                        pos([p[0] - n[0] * half, p[1] - n[1] * half]),
                        pos([p[0] + n[0] * half, p[1] + n[1] * half]),
                    ],
                    stroke,
                );
            };
            for t in crate::ruler::ticks(r.length(), step, t0, t1) {
                cross(t, 3.0);
            }
            if t0 <= 0.0 {
                cross(0.0, 7.0);
            }
            if t1 >= 1.0 {
                cross(1.0, 7.0);
            }
        }
        let mid = at(f64::midpoint(t0, t1));
        let mut text = crate::ruler::label(r, dbu);
        // The total of a chain is a second line under the label of its last ruler.
        if let Some((_, total)) = totals.iter().find(|(i, _)| *i == n) {
            text.push('\n');
            text.push_str(&crate::ruler::total_text(*total, dbu));
        }
        let galley = painter.layout_no_wrap(text, FontId::monospace(12.0), color);
        let at_label = Rect::from_center_size(
            pos([mid[0], mid[1]]) - Vec2::new(0.0, galley.size().y / 2.0 + 10.0),
            galley.size() + Vec2::new(10.0, 4.0),
        );
        painter.rect_filled(at_label, 3.0, back.gamma_multiply(0.85));
        painter.galley(at_label.min + Vec2::new(5.0, 2.0), galley, color);
    }
}

/// What the canvas tells the shell.
#[derive(Default)]
pub struct Out {
    /// The pointer in DBU.
    pub pointer: Option<[f64; 2]>,
    /// A tool the keyboard asked for.
    pub set_tool: Option<Tool>,
}

/// The box of a world rectangle on the screen in f64 points, `[x0, y0, x1, y1]`.
fn screen_box(rect: Rect, cam: &Camera, r: [i32; 4]) -> [f64; 4] {
    let a = screen_point(rect, cam, [f64::from(r[0]), f64::from(r[1])]);
    let b = screen_point(rect, cam, [f64::from(r[2]), f64::from(r[3])]);
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[0].max(b[0]),
        a[1].max(b[1]),
    ]
}

/// The part of a world rectangle that is on the canvas (with the margin), clipped in f64 before
/// it becomes an f32 rectangle.
pub(crate) fn rect_of(rect: Rect, cam: &Camera, r: [i32; 4]) -> Option<Rect> {
    visible(screen_box(rect, cam, r), rect)
}

/// Draws the canvas into `ui` and handles its input. `fit` asks for the camera that fits the die.
#[allow(
    clippy::too_many_lines,
    reason = "one frame: camera, tiles, overlays and picking in order"
)]
pub fn show(
    ui: &mut egui::Ui,
    c: &mut Connected,
    tool: Tool,
    fit: bool,
    zoom_step: &mut Option<f64>,
    view_rulers: &mut bool,
) -> Out {
    let c_zoom_step = zoom_step;
    let ctx = ui.ctx().clone();
    let ppp = f64::from(ctx.pixels_per_point());
    if !ctx.egui_wants_keyboard_input() && ctx.input(|i| view_rulers_toggle_in(&i.events)) {
        *view_rulers = !*view_rulers;
    }
    // The rulers along the top and the left edge take their room from the canvas.
    let (full, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    let thick = if *view_rulers {
        crate::vruler::THICKNESS
    } else {
        0.0
    };
    let rect = Rect::from_min_max(
        full.min + Vec2::splat(thick),
        full.max.max(full.min + Vec2::splat(thick)),
    );
    let resp = ui.interact(
        rect,
        ui.make_persistent_id("canvas"),
        Sense::click_and_drag(),
    );
    let view_pts = rect.size();
    // The viewport the paint callback gets: the camera, the scissors and the shader share it.
    let (origin_px, size_px) = crate::tiles::gpu::viewport_px(rect, ppp as f32);
    let view_px = [f64::from(size_px[0]), f64::from(size_px[1])];
    let world = c.core.world();

    if (!c.fitted || fit) && view_pts.x > 10.0 && view_pts.y > 10.0 {
        let first = !c.fitted;
        c.fit = fit_camera(c.die(), view_pts);
        if first {
            c.cam = c.fit;
            c.tween = None;
        } else {
            c.zoom_to(&ctx, c.fit);
        }
        c.fitted = true;
    }
    c.step_camera(&ctx);

    // Camera. The middle button pans in every tool; the primary button pans with the select and
    // pan tools, draws a ruler with the ruler tool and a rectangle with the zoom tool.
    let buttons = ctx.input(|i| Buttons {
        primary: i.pointer.primary_down(),
        middle: i.pointer.middle_down(),
        secondary: i.pointer.secondary_down(),
    });
    let action = if resp.dragged() {
        drag_action(tool, buttons)
    } else {
        Drag::None
    };
    if action == Drag::Pan {
        c.tween = None;
        let d = resp.drag_delta();
        c.cam.center[0] -= f64::from(d.x) / c.cam.scale;
        c.cam.center[1] += f64::from(d.y) / c.cam.scale;
    }
    if resp.hovered() {
        let (scroll, zoom, ptr) = ui.input(|i| {
            (
                wheel_zoom_delta(i.smooth_scroll_delta, i.modifiers),
                i.zoom_delta(),
                i.pointer.hover_pos(),
            )
        });
        let factor = (f64::from(scroll) * 0.0015).exp() * f64::from(zoom);
        if (factor - 1.0).abs() > 1e-6 {
            c.tween = None;
            c.cam = zoom_about(
                &c.cam,
                rect,
                factor,
                ptr.unwrap_or(rect.center()),
                c.fit.scale,
            );
        }
    }
    if let Some(factor) = c_zoom_step.take() {
        let target = zoom_about(&c.cam, rect, factor, rect.center(), c.fit.scale);
        c.zoom_to(&ctx, target);
    }
    // The zoom tool: a drag shows a rectangle and fits the view to it on release; a click, or a
    // drag under four points, zooms in at the point, with Alt or Shift out. Escape cancels.
    if tool != Tool::Zoom || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        c.zoom_drag = None;
    }
    if tool == Tool::Zoom {
        if resp.drag_started_by(egui::PointerButton::Primary)
            && let Some(p) = ctx.input(|i| i.pointer.press_origin())
        {
            c.zoom_drag = Some([p, p]);
        }
        if let Some(drag) = &mut c.zoom_drag {
            if let Some(p) = ctx.input(|i| i.pointer.latest_pos()) {
                drag[1] = p;
            }
            if ctx.input(|i| i.pointer.primary_released()) {
                let out = ctx.input(|i| i.modifiers.alt || i.modifiers.shift);
                let [a, b] = *drag;
                c.zoom_drag = None;
                let target = zoom_release(&c.cam, rect, a, b, out, c.fit.scale);
                c.zoom_to(&ctx, target);
            }
        } else if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let out = ctx.input(|i| i.modifiers.alt || i.modifiers.shift);
            let target = zoom_release(&c.cam, rect, p, p, out, c.fit.scale);
            c.zoom_to(&ctx, target);
        }
    }

    // The number keys toggle a routing layer with the cut above it, unless a text field has the
    // keyboard.
    if !ctx.egui_wants_keyboard_input()
        && let Some(key) = ctx.input(|i| digit_in(&i.events))
    {
        c.layers.key(key.0, key.1);
        c.apply_layers();
    }
    // Escape brings back the state before a solo, unless a text field has the keyboard.
    if escape_ends_solo(
        c.layers.solo.is_some(),
        ctx.egui_wants_keyboard_input(),
        ctx.input(|i| i.key_pressed(egui::Key::Escape)),
        crate::kit::layers::filter_had_focus(&ctx),
    ) {
        c.layers.restore();
        c.apply_layers();
    }

    // Rulers: I takes the ruler tool and Shift+I removes every ruler (the key registry of the
    // adapter); Escape drops the live one and ends the chain; clicks with the tool make them.
    let set_tool: Option<Tool> = None;
    if live_ruler_ends(
        tool,
        ctx.input(|i| i.key_pressed(egui::Key::Escape)),
        ctx.egui_wants_keyboard_input(),
    ) {
        c.rulers.esc();
    }
    // Tiles.
    let now = ctx.input(|i| i.time);
    c.core.poll(now);
    let overlay_style = crate::view_style::overlay_style(&ctx);
    let FrameLayers {
        ctree,
        hier,
        drc_on,
        drc_bins,
    } = frame_layers(c, &ctx, &overlay_style, ppp);
    let plan = c.core.plan(&c.cam, view_px, ppp, now);
    // The markers in view are counted while they are drawn one by one.
    c.drc.view = (drc_on && !drc_bins).then(|| {
        let a = to_world(rect, &c.cam, rect.left_top());
        let b = to_world(rect, &c.cam, rect.right_bottom());
        let r = |v: f64| v.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        [
            r(a[0].min(b[0])),
            r(a[1].min(b[1])),
            r(a[0].max(b[0])),
            r(a[1].max(b[1])),
        ]
    });
    let (drc, route) = frame_params(c, &overlay_style, ppp, plan.z);

    // The ruler tool: a click starts a ruler, which follows the pointer (also while the middle
    // button pans the view under it) and snaps to the drawn features near the pointer, not with
    // Alt held; the next click fixes its end and starts the next ruler there. The target is
    // marked.
    let mut snap_marker: Option<crate::snap::Snap> = None;
    if tool == Tool::Ruler {
        let (alt, shift) = ctx.input(|i| (i.modifiers.alt, i.modifiers.shift));
        let radius = crate::snap::SNAP_POINTS / c.cam.scale;
        let vis = c.visibility();
        let core = &mut c.core;
        let mut find = |q: [f64; 2]| {
            // The blobs of the planned tiles within the radius of the point, once each.
            let near = crate::snap::near_blobs(
                plan.draws
                    .iter()
                    .map(|d| (d.group, d.source, d.area.bounds(&world))),
                q,
                radius,
            );
            let held: Vec<_> = near
                .iter()
                .filter_map(|(g, id)| core.loaded(*g, *id).map(|l| (*g, l)))
                .collect();
            let tiles: Vec<(u16, &sc_tiles::Tile, &[sc_tiles::Layer])> = held
                .iter()
                .map(|(g, l)| (*g, &l.tile, l.raster_layers.as_slice()))
                .collect();
            crate::snap::snap(q, radius, &tiles, &vis)
        };
        let pointer = ctx
            .input(|i| i.pointer.latest_pos())
            .map(|p| to_world(rect, &c.cam, p));
        let over = resp.hovered() || resp.dragged();
        if let Some(a) = c.rulers.live.map(|r| r.a) {
            if over && let Some(p) = pointer {
                let (end, s) = crate::snap::end_point(a, p, shift, alt, &mut find);
                c.rulers.follow(end);
                // The marker sits at the end of the ruler (on the axis with Shift).
                snap_marker = s.map(|s| crate::snap::Snap {
                    at: end,
                    kind: s.kind,
                });
            }
        } else if over
            && !alt
            && let Some(p) = pointer
        {
            snap_marker = find(p);
        }
        if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let w = to_world(rect, &c.cam, p);
            let end = match c.rulers.live.map(|r| r.a) {
                Some(a) => crate::snap::end_point(a, w, shift, alt, &mut find).0,
                None => crate::snap::end_point(w, w, false, alt, &mut find).0,
            };
            c.rulers.click(end);
        }
    }
    let st = style_for(&ctx);
    let role = |r: ObjectRole| st.object(r).stroke.color;
    ui.painter().rect_filled(rect, 0.0, st.background);
    let cam = c.cam;
    let cb = tile_callback(
        c,
        &ctx,
        &plan,
        (&cam, origin_px, size_px),
        ppp,
        (ctree, drc, hier, route),
    );
    ui.painter().add(egui::Shape::Callback(
        egui_wgpu::Callback::new_paint_callback(rect, cb),
    ));

    let painter = ui.painter_at(rect);
    // The die.
    for side in die_sides(c.die(), &c.cam, rect) {
        painter.line_segment(side, Stroke::new(1.0, role(ObjectRole::Die)));
    }
    // The selected net: the rest dims, its wiring is drawn on every layer.
    let view = {
        let a = to_world(rect, &c.cam, rect.left_top());
        let b = to_world(rect, &c.cam, rect.right_bottom());
        crate::netdraw::view_box(a, b)
    };
    c.want_window(view);
    crate::netdraw::under(&painter, rect, c, &overlay_style);
    crate::timing::view::under(&painter, rect, c, &overlay_style);
    // The net overlay and the selection.
    if let Some(h) = &c.highlight {
        for r in &h.rects {
            let Some(b) = rect_of(rect, &c.cam, *r) else {
                continue;
            };
            painter.rect_stroke(
                b.expand(1.0),
                0.0,
                Stroke::new(2.0, role(ObjectRole::Highlight)),
                egui::StrokeKind::Outside,
            );
        }
    }
    if let Some(b) = c
        .pick
        .as_ref()
        .and_then(|p| p.rect)
        .and_then(|r| rect_of(rect, &c.cam, r))
    {
        painter.rect_stroke(
            b.expand(2.0),
            0.0,
            Stroke::new(2.0, role(ObjectRole::Selection)),
            egui::StrokeKind::Outside,
        );
    }
    crate::ctree::tilelayer::over(&painter, rect, c, overlay_style);
    crate::hier::tilelayer::over(&painter, rect, c, overlay_style);
    crate::drc::tilelayer::over(&painter, rect, c, overlay_style);
    let bin_hover = if drc_on && drc_bins {
        resp.hover_pos()
            .map(|p| to_world(rect, &c.cam, p))
            .and_then(|w| crate::drc::tilelayer::bin_at(c, w, &plan.draws))
    } else {
        None
    };
    crate::drc::tilelayer::follow_card(&mut c.drc, bin_hover);
    // The route map cell under the pointer is the card of the layer.
    c.routemap.pointer = resp.hover_pos();
    c.routemap.card = if c.routemap.group_name().is_some() {
        resp.hover_pos()
            .map(|p| to_world(rect, &c.cam, p))
            .and_then(|w| crate::routemap::cell_at(c, w, &plan.draws))
    } else {
        None
    };
    // The hierarchy under the pointer: its cluster is asked for once per cell and shown as a tip.
    let hovered_cell = if tool.picks_hierarchy() {
        resp.hover_pos()
            .and_then(|p| cell_row_at(c, rect, p, ppp, &plan))
    } else {
        None
    };
    c.hier.hover_cell(hovered_cell);
    crate::hier::tilelayer::tip(ui, rect, c, overlay_style, resp.hover_pos());
    crate::netdraw::over(&painter, rect, c, overlay_style);
    crate::timing::view::over(&painter, rect, c, overlay_style);
    let instance_names = c.proj.instance_names && labels_active(plan.z, world.zmax, plan.sharp);
    let macro_names = macro_names_shown(c.proj.macro_names, &c.proj.mask);
    if instance_names || macro_names {
        labels(c, &painter, rect, &plan, instance_names, macro_names);
    }
    // The HUD is drawn last of the canvas parts so that no label shows through its plates.
    let _ = hud(ui, rect, c, overlay_style, plan.z);
    draw_rulers(&painter, rect, c, role(ObjectRole::Ruler), st.background);
    if let Some(s) = snap_marker {
        draw_snap_marker(&painter, rect, &c.cam, s, role(ObjectRole::Ruler));
    }
    if let Some([a, b]) = c.zoom_drag {
        let r = Rect::from_two_pos(a, b).intersect(rect);
        painter.rect_filled(r, 0.0, role(ObjectRole::Highlight).gamma_multiply(0.15));
        painter.rect_stroke(
            r,
            0.0,
            Stroke::new(1.5, role(ObjectRole::Highlight)),
            egui::StrokeKind::Inside,
        );
    }

    // Picking.
    if matches!(tool, Tool::Select | Tool::SelectHierarchy)
        && resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let mods = ctx.input(|i| i.modifiers);
        do_pick(c, rect, p, ppp, &plan, mods, tool);
    }

    state_banner(&painter, rect, c, &plan);
    if tool == Tool::Select
        && let Some(p) = resp.hover_pos()
        && let Some(text) = unselectable_tip(&ctx, c, rect, p, ppp, &plan)
    {
        let _ = resp.clone().on_hover_text(text);
    }
    let hover = resp.hover_pos().map(|p| to_world(rect, &c.cam, p));
    let busy = {
        let (q, f) = c.core.pyramid().fetcher.counts();
        q + f > 0 || c.core.staging_cid().is_some()
    };
    if busy {
        ctx.request_repaint_after(Duration::from_millis(16));
    }
    if *view_rulers {
        let st = style_for(&ctx);
        draw_view_rulers(ui, full, rect, c, &st);
    }
    Out {
        pointer: hover,
        set_tool,
    }
}

/// The largest and the smallest font of an instance label, in points.
const LABEL_MAX: f32 = 16.0;
const LABEL_MIN: f32 = 7.0;
/// The steps in which the font grows from the smallest to the largest.
const LABEL_STEP: f32 = 0.5;
/// The fewest characters of a name that an elided label keeps.
const LABEL_MIN_TAIL: usize = craft_core::fit_name::MIN_TAIL;
/// The width of a monospace character over its font size.
const LABEL_ASPECT: f32 = 0.6;
/// The distance of two lines of a label over its font size.
const LABEL_LINE: f32 = 1.1;

/// What the canvas draws the hierarchy layer with this frame: the theme of `ctx`, the cell colour
/// of the placement and `ppp` physical pixels a point; none while the layer is off.
pub(crate) fn hier_draw(
    c: &Connected,
    ctx: &egui::Context,
    ppp: f64,
) -> Option<crate::tiles::gpu::HierDraw> {
    crate::hier::tilelayer::draw_params(
        &c.hier,
        &crate::view_style::overlay_style(ctx),
        style_for(ctx).object(ObjectRole::Cell).stroke.color,
        ppp as f32,
    )
}

/// The paint callback of the tiles of a frame: the plan of `c` seen by the camera `cam` with the
/// viewport `(origin_px, size_px)` in physical pixels, the styles of `ctx`, the layers of `c` and
/// the clock tree, rule check and hierarchy layers. It takes the GPU work of the core. The canvas paints with
/// it and so do the render tests.
pub(crate) fn tile_callback(
    c: &mut Connected,
    ctx: &egui::Context,
    plan: &Plan,
    (cam, origin_px, size_px): (&Camera, [f32; 2], [f32; 2]),
    ppp: f64,
    (ctree, drc, hier, route): (
        Option<crate::tiles::gpu::CtreeDraw>,
        Option<crate::tiles::gpu::DrcDraw>,
        Option<crate::tiles::gpu::HierDraw>,
        Option<crate::tiles::gpu::DrcDraw>,
    ),
) -> TileCallback {
    let st = style_for(ctx);
    TileCallback {
        world: c.core.world(),
        die: Some(c.die().map(|v| v.round() as i64)),
        work: c.core.take_gpu_work(),
        draws: plan.draws.clone(),
        scale: (cam.scale * ppp) as f32,
        view: size_px,
        center: cam.center,
        origin_px,
        vis: c.visibility(),
        placement: placement_styles(&st),
        tech: {
            let mut tech = st.technologies.clone();
            crate::view_style::with_dense_dots(&mut tech, &c.proj.dense_dots);
            crate::view_style::with_opacity(&mut tech, &c.proj.opacity);
            tech
        },
        unknown: st.unknown,
        routing: c.core.meta().tech_routing.clone(),
        sizes: c.core.meta().sizes.clone(),
        ppp: ppp as f32,
        hatch: st.obstruction_alpha,
        ctree,
        drc,
        hier,
        route,
    }
}

#[allow(
    clippy::many_single_char_names,
    reason = "a, b the corners of the view and r the rounding"
)]
/// The HUD of the canvas: the legend of the clock tree, then the scale bar, the legend and the
/// cards of the rule check, laid out by one [`crate::kit::hud::Flow`]. The places it gave.
pub fn hud(
    ui: &mut egui::Ui,
    rect: Rect,
    c: &mut Connected,
    style: crate::view_style::OverlayStyle,
    z: u8,
) -> Vec<Rect> {
    let mut flow = crate::kit::hud::Flow::new(rect);
    crate::ctree::tilelayer::legend(&ui.painter_at(rect), &mut flow, c, style);
    {
        let a = to_world(rect, &c.cam, rect.left_top());
        let b = to_world(rect, &c.cam, rect.right_bottom());
        let r = |v: f64| v.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        let view = [
            r(a[0].min(b[0])),
            r(a[1].min(b[1])),
            r(a[0].max(b[0])),
            r(a[1].max(b[1])),
        ];
        let die = c.die();
        let fit = f64::from(view[0]) <= die[0]
            && f64::from(view[1]) <= die[1]
            && f64::from(view[2]) >= die[2]
            && f64::from(view[3]) >= die[3];
        crate::hier::tilelayer::hud(ui, &mut flow, c, style, view, fit);
    }
    crate::drc::tilelayer::hud(ui, rect, &mut flow, c, style, z);
    crate::routemap::hud(ui, rect, &mut flow, c, style, z);
    flow.placed().to_vec()
}

/// What the layers of a frame are, besides the placement: the clock tree and hierarchy draws and
/// whether the rule check layer is on, and drawn as bins.
pub(crate) struct FrameLayers {
    pub ctree: Option<crate::tiles::gpu::CtreeDraw>,
    pub hier: Option<crate::tiles::gpu::HierDraw>,
    pub drc_on: bool,
    pub drc_bins: bool,
}

/// Names the groups of the layers of a frame and shows them in the core: the placement and the
/// technology layers that are on, and the clock tree, rule check (markers or bins), route map and
/// hierarchy layers that are on, each built on request under the name its model gives. The one
/// place the window and the headless snapshot say which groups a frame draws.
pub(crate) fn frame_layers(
    c: &mut Connected,
    ctx: &egui::Context,
    overlay_style: &crate::view_style::OverlayStyle,
    ppp: f64,
) -> FrameLayers {
    let mut shown = shown_groups(&c.proj.tech_on, &c.core.meta().groups);
    // The clock tree layer is one more group of the same pipeline.
    let ctree = crate::ctree::tilelayer::draw_params(&c.ctree, overlay_style, ppp as f32);
    c.core.set_ctree_build(c.ctree.build());
    if ctree.is_some() {
        shown.push(crate::tiles::CTREE_GROUP);
    }
    // The rule check layer is two more: the markers at fine zoom, the bins below it.
    let drc_names = crate::drc::tilelayer::group_names(&c.drc);
    c.core.set_lazy(
        crate::tiles::DRC_GROUP,
        drc_names.as_ref().map(|n| n.0.as_str()),
    );
    c.core.set_lazy(
        crate::tiles::DRC_BIN_GROUP,
        drc_names.as_ref().map(|n| n.1.as_str()),
    );
    let drc_bins = crate::drc::tilelayer::bins_shown(c.cam.scale, crate::drc::view::dbu_of(c));
    let drc_on = drc_names.is_some() && crate::drc::tilelayer::layer_on(&c.drc);
    if drc_on {
        shown.push(if drc_bins {
            crate::tiles::DRC_BIN_GROUP
        } else {
            crate::tiles::DRC_GROUP
        });
    }
    // The route map: one group named by the build of the job, drawn as the Layers tab says.
    c.routemap.view = crate::kit::overlay::heat::HeatView {
        mode: c.proj.route_mode,
        mask: c.proj.route_mask,
    };
    c.core.set_heat_view(c.routemap.view);
    let route_name = c.routemap.group_name();
    c.core
        .set_lazy(crate::tiles::ROUTE_GROUP, route_name.as_deref());
    if route_name.is_some() {
        shown.push(crate::tiles::ROUTE_GROUP);
    }
    // The hierarchy colours: one group named by the state of the server.
    c.core.set_lazy(
        crate::tiles::HIER_GROUP,
        crate::hier::tilelayer::group_name(&c.hier).as_deref(),
    );
    let hier = hier_draw(c, ctx, ppp);
    if hier.is_some() {
        shown.push(crate::tiles::HIER_GROUP);
    }
    c.core.set_groups(&shown);
    FrameLayers {
        ctree,
        hier,
        drc_on,
        drc_bins,
    }
}

/// The draw parameters of the layers that read the plan: the rule check (its largest bin of the
/// level) and the route map (its largest value of the level).
pub(crate) fn frame_params(
    c: &Connected,
    overlay_style: &crate::view_style::OverlayStyle,
    ppp: f64,
    z: u8,
) -> (
    Option<crate::tiles::gpu::DrcDraw>,
    Option<crate::tiles::gpu::DrcDraw>,
) {
    let route =
        crate::routemap::draw_params(&c.routemap, overlay_style, c.core.heat_max(z).unwrap_or(1));
    let drc = crate::drc::tilelayer::draw_params(
        &c.drc,
        overlay_style,
        ppp as f32,
        crate::drc::tilelayer::max_bin(c, z),
    );
    (drc, route)
}

/// The groups to show: the placement layers and the technology layers that are on and exist.
fn shown_groups(on: &std::collections::BTreeSet<u16>, present: &[u16]) -> Vec<u16> {
    let mut v = vec![sc_tiles::PLACEMENT];
    v.extend(on.iter().copied().filter(|g| present.contains(g)));
    v
}

/// Labels are drawn only when the view is shown at the finest level and every tile of it is
/// known: then every cell of the view has its label or none has. A coarser view, or one with
/// finer tiles cached only where it was visited before, shows none.
fn labels_active(plan_z: u8, zmax: u8, sharp: bool) -> bool {
    plan_z == zmax && sharp
}

/// True when the names of macros are drawn: the Macro names switch is on and so is the Macros
/// row (a name over nothing is not drawn).
fn macro_names_shown(macro_names: bool, mask: &[bool; crate::tiles::gpu::SLOTS]) -> bool {
    macro_names && crate::tiles::slot_of(Kind::Macros).is_some_and(|s| mask[s])
}

/// True when the names of I/O cells are drawn: the Instance names switch is on and so is the I/O
/// cells row (a name over nothing is not drawn).
fn io_names_shown(instance_names: bool, mask: &[bool; crate::tiles::gpu::SLOTS]) -> bool {
    instance_names && crate::tiles::slot_of(Kind::IoCells).is_some_and(|s| mask[s])
}

/// What to draw in an instance cell.
#[derive(Clone, Debug, PartialEq)]
struct LabelFit {
    /// The lines of the text, joined by `\n`.
    text: String,
    size: f32,
    /// Drawn upwards, reading from the bottom.
    rotated: bool,
    /// The size of the drawn box on the screen, in points (after the rotation).
    w: f32,
    h: f32,
}

/// The lines of the trailing segments `segs`, `…/` in front when `cut`, broken after a `/` so that
/// none is longer than `cols`; `None` when a segment alone is too long or the lines are too many.
fn wrap(segs: &[&str], cut: bool, cols: usize, lines: usize) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let prefix = if cut { "…/" } else { "" };
    let mut cur = prefix.to_owned();
    let mut len = cur.chars().count();
    for (i, seg) in segs.iter().enumerate() {
        let piece = if i + 1 < segs.len() {
            craft_core::hier_name::prefix_of(seg)
        } else {
            (*seg).to_owned()
        };
        let n = piece.chars().count();
        if len + n > cols {
            // Nothing before it on the line but the cut mark: it cannot move to the next line.
            if cur.chars().count() == prefix.chars().count() || n > cols {
                return None;
            }
            out.push(std::mem::take(&mut cur));
            len = 0;
        }
        cur.push_str(&piece);
        len += n;
    }
    out.push(cur);
    (out.len() <= lines).then_some(out)
}

/// The text of the most trailing segments of the path that fit in `cols` by `lines`: the whole
/// path when it fits, else `…/` and the last segments, the leaf whole. `None` when not even the
/// leaf fits. Returns the number of segments and their lines.
fn choose(segs: &[&str], cols: usize, lines: usize) -> Option<(usize, Vec<String>)> {
    (1..=segs.len())
        .rev()
        .find_map(|k| wrap(&segs[segs.len() - k..], k < segs.len(), cols, lines).map(|l| (k, l)))
}

/// The label of a path in a space of `w` by `h` points, at the largest font in which it fits.
fn layout(path: &str, w: f32, h: f32) -> Option<(Vec<String>, f32)> {
    let segs: Vec<&str> = craft_core::hier_name::split(path)
        .filter(|s| !s.is_empty())
        .collect();
    if segs.is_empty() {
        return None;
    }
    let grid = |size: f32| {
        (
            (w / (LABEL_ASPECT * size)).floor().max(0.0) as usize,
            (h / (LABEL_LINE * size)).floor().max(0.0) as usize,
        )
    };
    let (cols, lines) = grid(LABEL_MIN);
    if cols < 1 || lines < 1 {
        return None;
    }
    let Some((k, _)) = choose(&segs, cols, lines) else {
        // The leaf alone is too long: the end of it tells the registers of a bank apart, so the
        // start goes (a leaf with a dot keeps a start and the dot, see `fit_name`). Fewer than
        // `MIN_TAIL` characters after the ellipsis are noise: then there is no label.
        let leaf = segs[segs.len() - 1];
        if cols < 1 + LABEL_MIN_TAIL {
            return None;
        }
        let cut = craft_core::fit_name::fit_name(leaf, cols as f32, &|s| s.chars().count() as f32);
        return Some((vec![cut], LABEL_MIN));
    };
    let steps = ((LABEL_MAX - LABEL_MIN) / LABEL_STEP).round() as u32;
    (0..=steps).rev().find_map(|i| {
        let size = LABEL_MIN + i as f32 * LABEL_STEP;
        let (cols, lines) = grid(size);
        if cols < 1 || lines < 1 {
            return None;
        }
        let cut = k < segs.len();
        wrap(&segs[segs.len() - k..], cut, cols, lines).map(|l| (l, size))
    })
}

/// The label of an instance in a cell of `cell_w` by `cell_h` points. The font grows with the
/// cell, from 7 to 16 points. The text is the whole path when it fits, else `…/` and as many
/// trailing segments as fit, broken after a `/` over as many lines as the cell holds, the leaf
/// whole; only a leaf wider than the cell is cut by `fit_name` (`…` and its end, or for a dotted
/// leaf a start, `…` and the part from the last dot). A tall thin cell shows
/// the text turned by 90 degrees when that shows more of it. `None` when not even that fits.
/// The result is never larger than the cell.
fn fit_label(path: &str, cell_w: f32, cell_h: f32) -> Option<LabelFit> {
    // A little room so that rounding never pushes a glyph over the edge.
    let (rw, rh) = (cell_w - 1.0, cell_h - 1.0);
    let shown = |l: &(Vec<String>, f32)| {
        l.0.iter()
            .flat_map(|s| s.chars())
            .filter(|c| *c != '…')
            .count()
    };
    let flat = layout(path, rw, rh);
    let turned = layout(path, rh, rw);
    let (lines, size, rotated) = match (flat, turned) {
        (Some(f), Some(t)) if shown(&t) > shown(&f) => (t.0, t.1, true),
        (Some(f), _) => (f.0, f.1, false),
        (None, Some(t)) => (t.0, t.1, true),
        (None, None) => return None,
    };
    let cols = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let (along, across) = (
        cols as f32 * LABEL_ASPECT * size,
        lines.len() as f32 * LABEL_LINE * size,
    );
    let (w, h) = if rotated {
        (across, along)
    } else {
        (along, across)
    };
    Some(LabelFit {
        text: lines.join("\n"),
        size,
        rotated,
        w,
        h,
    })
}

/// The most labels drawn: a safety limit, not a budget; what fits on the screen is decided by
/// the collision check.
const LABEL_LIMIT: usize = 4000;
/// The space kept free around a placed label, in points.
const LABEL_PAD: f32 = 1.5;
/// The side of a cell of the grid that finds colliding labels, in points.
const LABEL_GRID: f32 = 32.0;

/// An instance name that fits its cell on the screen.
#[derive(Clone, Debug, PartialEq)]
struct Candidate {
    /// 0 for a macro name, 1 for an instance name: macros are placed first.
    rank: u8,
    /// The instance, for a stable order.
    object: u64,
    /// The area of the instance in DBU squared: the priority, which a pan or a zoom does not
    /// change (the screen area would jitter with the rounding of the camera).
    area: i64,
    /// The cell of the instance on the screen.
    cell: Rect,
    /// What to draw in it.
    fit: LabelFit,
}

impl Candidate {
    /// The box of the text, centred in the cell.
    fn text_box(&self) -> Rect {
        Rect::from_center_size(self.cell.center(), egui::vec2(self.fit.w, self.fit.h))
    }
}

/// The labels to draw: the candidates in the order of their cell area (largest first), then
/// their object, each kept if its text box, with a small padding, overlaps none kept before it
/// (a macro name is kept whatever it touches: macros do not overlap, and it is placed first),
/// at most `limit` of them. The result does not depend on the order of the input.
fn place_labels(mut cands: Vec<Candidate>, limit: usize) -> Vec<Candidate> {
    cands.sort_by(|a, b| {
        a.rank
            .cmp(&b.rank)
            .then(b.area.cmp(&a.area))
            .then(a.object.cmp(&b.object))
            .then(a.cell.min.x.total_cmp(&b.cell.min.x))
            .then(a.cell.min.y.total_cmp(&b.cell.min.y))
    });
    let mut grid: HashMap<(i32, i32), Vec<Rect>> = HashMap::new();
    let mut out = Vec::new();
    let span = |r: Rect| {
        let g = |v: f32| (v / LABEL_GRID).floor() as i32;
        (g(r.min.x), g(r.min.y), g(r.max.x), g(r.max.y))
    };
    for c in cands {
        if out.len() >= limit {
            break;
        }
        let b = c.text_box().expand(LABEL_PAD);
        let (x0, y0, x1, y1) = span(b);
        // Macros do not overlap, so their names never collide with one another (the padded boxes
        // of two macros that touch would): a macro name is always kept and only reserves its
        // box; the names of instances are placed around it.
        let free = c.rank == 0
            || (x0..=x1).all(|x| {
                (y0..=y1).all(|y| {
                    grid.get(&(x, y))
                        .is_none_or(|v| v.iter().all(|o| !o.intersects(b)))
                })
            });
        if !free {
            continue;
        }
        for x in x0..=x1 {
            for y in y0..=y1 {
                grid.entry((x, y)).or_default().push(b);
            }
        }
        out.push(c);
    }
    out
}

#[allow(
    clippy::many_single_char_names,
    reason = "c is the connection, r the rectangle of an instance"
)]
fn labels(
    c: &mut Connected,
    painter: &egui::Painter,
    rect: Rect,
    plan: &Plan,
    instances: bool,
    macros: bool,
) {
    let zmax = c.core.world().zmax;
    let mut cands = Vec::new();
    let io_names = io_names_shown(instances, &c.proj.mask);
    // A macro is named in every tile it touches: one name per object, in the visible part.
    let mut seen = std::collections::BTreeSet::new();
    for d in &plan.draws {
        if d.group != sc_tiles::PLACEMENT {
            continue;
        }
        let Some(l) = c.core.loaded(d.group, d.source) else {
            continue;
        };
        // The names of macros are in the tiles of every level where the macro is a vector, so a
        // macro is named as soon as its name fits; the names of instances only at the finest
        // level, where every tile of the view is exact.
        let exact = d.source.z == zmax && d.source == d.area;
        collect_names(
            &l.tile,
            rect,
            &c.cam,
            [macros, instances && exact],
            io_names && exact,
            &mut seen,
            &mut cands,
        );
    }
    for cand in place_labels(cands, LABEL_LIMIT) {
        paint_label(
            &painter.with_clip_rect(cand.cell.intersect(painter.clip_rect())),
            &cand,
        );
    }
}

/// The candidates for the names of the tile `tile`: macros (rank 0) when `on[0]`, instances
/// (rank 1) when `on[1]`. An object that is in `seen` already is skipped and each one taken is
/// added, so a macro that is named in every tile it touches gets one candidate, in its visible
/// part, however many of its tiles are drawn.
fn collect_names(
    tile: &sc_tiles::Tile,
    rect: Rect,
    cam: &Camera,
    on: [bool; 2],
    io_names: bool,
    seen: &mut std::collections::BTreeSet<(u8, u64)>,
    out: &mut Vec<Candidate>,
) {
    for (layer, rank, on) in [
        (Layer::MACROS, 0u8, on[0]),
        (Layer::INSTANCES, 1, on[1]),
        // The names of the pads go with the names of the instances, and only while the I/O cells
        // row is on (`io_names`).
        (Layer::IO_CELLS, 1, on[1] && io_names),
    ] {
        if !on {
            continue;
        }
        let Some(boxes) = tile.vectors.iter().find(|v| v.0 == layer) else {
            continue;
        };
        for (obj, text) in &tile.labels {
            let Ok(i) = boxes.1.binary_search_by_key(obj, |f| f.object) else {
                continue;
            };
            let r = boxes.1[i].rect;
            let Some((cell, fit)) = label_cell(rect, cam, r, text) else {
                continue;
            };
            // Taken only when it has a cell on the canvas: another tile may show more of it.
            if !seen.insert((rank, *obj)) {
                continue;
            }
            out.push(Candidate {
                rank,
                object: *obj,
                area: i64::from(r[2] - r[0]) * i64::from(r[3] - r[1]),
                cell,
                fit,
            });
        }
    }
}

/// The label of an instance with the world rectangle `r`: the part of its cell that is on the
/// canvas (the label is centred there) and what fits in the whole cell. The cell is cut in f64 to
/// the canvas, so at 1000 points per DBU, where a cell is far larger than the screen, the label
/// still sits on the screen. `None` when the cell is off the canvas or nothing fits.
fn label_cell(rect: Rect, cam: &Camera, r: [i32; 4], text: &str) -> Option<(Rect, LabelFit)> {
    let b = screen_box(rect, cam, r);
    let cell = visible(b, rect).filter(|v| rect.intersects(*v))?;
    // The size of the whole cell, capped where the font cannot use more.
    let cap = f64::from(f32::MAX / 4.0);
    let fit = fit_label(
        text,
        (b[2] - b[0]).min(cap) as f32,
        (b[3] - b[1]).min(cap) as f32,
    )?;
    Some((cell, fit))
}

/// Draws a label: its lines centred in the cell, turned when the fit says so.
fn paint_label(painter: &egui::Painter, cand: &Candidate) {
    let ink = style_for(painter.ctx())
        .object(ObjectRole::Text)
        .stroke
        .color;
    let font = FontId::monospace(cand.fit.size);
    let lines: Vec<&str> = cand.fit.text.split('\n').collect();
    let pitch = LABEL_LINE * cand.fit.size;
    let centre = cand.cell.center();
    for (i, line) in lines.iter().enumerate() {
        // The centre of the line across the reading direction, from the middle of the box.
        let off = (i as f32 + 0.5 - lines.len() as f32 / 2.0) * pitch;
        let galley = painter.layout_no_wrap((*line).to_owned(), font.clone(), ink);
        if cand.fit.rotated {
            let at = centre + egui::vec2(off, 0.0) - galley.size() / 2.0;
            painter.add(
                egui::epaint::TextShape::new(at, galley, ink)
                    .with_angle_and_anchor(-std::f32::consts::FRAC_PI_2, Align2::CENTER_CENTER),
            );
        } else {
            painter.galley(
                centre + egui::vec2(0.0, off) - galley.size() / 2.0,
                galley,
                ink,
            );
        }
    }
}

/// The tip of a layer that is drawn under the pointer and that picking ignores: `met1 under the
/// pointer is not selectable`. Nothing is asked while every drawn layer is selectable, so the
/// work is a lookup in the tiles under the pointer, only when the user has switched a layer off.
/// [`unselectable_under`], asked again only when the pointer, what is selectable or the level
/// changed since the last frame.
fn unselectable_tip(
    ctx: &egui::Context,
    c: &mut Connected,
    rect: Rect,
    p: Pos2,
    ppp: f64,
    plan: &Plan,
) -> Option<String> {
    type Key = (Pos2, crate::tiles::Visibility, u8);
    let key: Key = (p, c.visibility(), plan.z);
    let id = egui::Id::unique("unselectable-tip");
    if let Some((k, text)) = ctx.data(|d| d.get_temp::<(Key, Option<String>)>(id))
        && k == key
    {
        return text;
    }
    let text = unselectable_under(c, rect, p, ppp, plan);
    ctx.data_mut(|d| d.insert_temp(id, (key, text.clone())));
    text
}

#[allow(
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    reason = "c is the connection, p the pointer, w the world point; tile bounds are far below 2^52"
)]
fn unselectable_under(
    c: &mut Connected,
    rect: Rect,
    p: Pos2,
    ppp: f64,
    plan: &Plan,
) -> Option<String> {
    let vis = c.visibility();
    if !vis.any_unpickable() {
        return None;
    }
    let w = to_world(rect, &c.cam, p);
    let world = c.core.world();
    let tol = 3.0 / (c.cam.scale * ppp);
    for d in plan.draws.iter().rev() {
        let b = d.area.bounds(&world);
        if w[0] < b[0] as f64 || w[0] >= b[2] as f64 || w[1] < b[1] as f64 || w[1] >= b[3] as f64 {
            continue;
        }
        let Some(l) = c.core.loaded(d.group, d.source) else {
            continue;
        };
        if let Some(f) = pick(&l.tile, w, tol, &|k| {
            vis.shows(d.group, k) && !vis.pickable(d.group, k)
        }) {
            let (kind, _) = crate::tiles::describe(f.object);
            let name = c
                .core
                .meta()
                .tech
                .get(usize::from(d.group))
                .filter(|_| d.group != sc_tiles::PLACEMENT)
                .cloned()
                .unwrap_or_else(|| kind.to_owned());
            return Some(format!("{name} under the pointer is not selectable"));
        }
    }
    None
}

#[allow(
    clippy::many_single_char_names,
    reason = "c is the connection, p the pointer, w the world point"
)]
fn do_pick(
    c: &mut Connected,
    rect: Rect,
    p: Pos2,
    ppp: f64,
    plan: &Plan,
    mods: egui::Modifiers,
    active: Tool,
) {
    if crate::timing::view::pick(c, rect, p) {
        return;
    }
    // A shown overlay that can be picked wins over the tool: the rule check layer is on top, a bin
    // filters the list to its markers, a marker is picked.
    if crate::drc::tilelayer::layer_on(&c.drc) {
        let w = to_world(rect, &c.cam, p);
        if crate::drc::tilelayer::bins_shown(c.cam.scale, crate::drc::view::dbu_of(c)) {
            if let Some((r, _)) = crate::drc::tilelayer::bin_at(c, w, &plan.draws) {
                c.drc.filter_within(Some(r));
                c.drc.want_raise();
                return;
            }
        } else if let Some((id, m)) = crate::drc::tilelayer::marker_at(c, rect, p, &plan.draws) {
            let rule = sc_tiles::drc::RULES[usize::from(m.rule).min(18)];
            let title = c
                .drc
                .check
                .as_ref()
                .and_then(|x| x.1.rules.iter().find(|r| r.rule == rule))
                .map_or_else(|| rule.to_owned(), |r| r.title.clone());
            let layer = c
                .core
                .meta()
                .tech
                .get(usize::from(m.layer))
                .cloned()
                .unwrap_or_default();
            c.drc.pick(
                id,
                Some(crate::drc::wire::Row {
                    id,
                    rule: rule.to_owned(),
                    title,
                    layer,
                    rect: m.rect,
                    owners: Vec::new(),
                }),
                None,
            );
            return;
        }
    }
    // The hierarchy tool picks the hierarchy of the cluster under the pointer (Cmd-click adds it);
    // a click on no cell clears both the cell pick and the hierarchy selection. The other tools
    // pick cells and objects.
    if active.picks_hierarchy() {
        match cell_row_at(c, rect, p, ppp, plan) {
            Some(row) => c.hier.pick_cell(row, mods.command),
            None => {
                if !mods.command {
                    c.hier.clear_selection();
                    clear_cell_pick(c);
                }
            }
        }
        return;
    }
    // One selection model: a cell pick clears the hierarchy selection unless Cmd adds.
    if !mods.command {
        c.hier.clear_selection();
    }
    let w = to_world(rect, &c.cam, p);
    let world = c.core.world();
    let tol = 3.0 / (c.cam.scale * ppp);
    let vis = c.visibility();
    // The topmost first: the technology layers are drawn over the placement.
    for d in plan.draws.iter().rev() {
        let b = d.area.bounds(&world);
        if w[0] < b[0] as f64 || w[0] >= b[2] as f64 || w[1] < b[1] as f64 || w[1] >= b[3] as f64 {
            continue;
        }
        let Some(l) = c.core.loaded(d.group, d.source) else {
            continue;
        };
        if let Some(f) = pick(&l.tile, w, tol, &|k| vis.pickable(d.group, k)) {
            c.select_feature(f.object, f.rect);
            return;
        }
    }
    // A click on nothing clears the pick; Cmd held keeps it, as it keeps the hierarchies.
    if !mods.command {
        clear_cell_pick(c);
    }
}

/// Drops the pick of a cell, net or marker.
fn clear_cell_pick(c: &mut Connected) {
    c.pick = None;
    c.canvas_at = crate::slot::next_selection();
    c.drc.unpick();
    c.props = None;
    c.highlight = None;
    c.links.clear();
}

/// The instance row of the cell under `p` that a click would pick, if any (instances and macros of
/// the placement layers).
#[allow(
    clippy::many_single_char_names,
    reason = "c the connection, p the pointer, w the world point"
)]
fn cell_row_at(c: &mut Connected, rect: Rect, p: Pos2, ppp: f64, plan: &Plan) -> Option<u32> {
    let w = to_world(rect, &c.cam, p);
    let world = c.core.world();
    let tol = 3.0 / (c.cam.scale * ppp);
    let vis = c.visibility();
    for d in plan.draws.iter().rev() {
        let b = d.area.bounds(&world);
        if w[0] < b[0] as f64 || w[0] >= b[2] as f64 || w[1] < b[1] as f64 || w[1] >= b[3] as f64 {
            continue;
        }
        let Some(l) = c.core.loaded(d.group, d.source) else {
            continue;
        };
        if let Some(f) = pick(&l.tile, w, tol, &|k| vis.pickable(d.group, k)) {
            let (kind, row) = crate::tiles::describe(f.object);
            if kind == "Instance" {
                return Some(row);
            }
        }
    }
    None
}

/// Says in the corner what the connection and the content id are doing.
fn state_banner(painter: &egui::Painter, rect: Rect, c: &Connected, plan: &Plan) {
    let style = style_for(painter.ctx());
    let tone = |r: ObjectRole| style.object(r).stroke.color;
    let shared = c.session.shared();
    let mut lines: Vec<(String, Color32)> = Vec::new();
    if let Link::Down(why) = &shared.link {
        lines.push((
            format!("Disconnected: {why}. The tiles in memory stay; reconnecting."),
            tone(ObjectRole::Alert),
        ));
    }
    if c.core.staging_cid().is_some() {
        lines.push(("Updating the view...".into(), tone(ObjectRole::Highlight)));
    }
    if let Some(note) = crate::tiles::reduced_note(plan) {
        lines.push((note, tone(ObjectRole::Alert)));
    }
    if !plan.no_hole {
        lines.push((
            "Loading tiles...".into(),
            tone(ObjectRole::Text).gamma_multiply(0.7),
        ));
    }
    let mut y = rect.top() + 8.0;
    for (text, color) in lines {
        let galley = painter.layout_no_wrap(text, FontId::proportional(12.5), color);
        let r = Rect::from_min_size(
            Pos2::new(rect.left() + 10.0, y),
            galley.size() + Vec2::new(12.0, 6.0),
        );
        painter.rect_filled(r, 4.0, style.background.gamma_multiply(0.7));
        painter.galley(r.min + Vec2::new(6.0, 3.0), galley, color);
        y += r.height() + 4.0;
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;

    const PATH: &str = "u_core/u_fpu/u_cast/held_status_q_reg[1]";

    fn lines(f: &LabelFit) -> Vec<&str> {
        f.text.split('\n').collect()
    }

    #[test]
    fn a_wide_cell_gets_the_full_path() {
        let f = fit_label(PATH, 700.0, 14.0).unwrap();
        assert_eq!(f.text, PATH);
        assert!(!f.rotated);
        assert_eq!(fit_label("plain", 100.0, 10.0).unwrap().text, "plain");
        // Empty segments are dropped.
        assert_eq!(fit_label("a//b/", 100.0, 10.0).unwrap().text, "a/b");
    }

    #[test]
    fn a_medium_cell_gets_the_trailing_segments_after_a_cut_mark() {
        // The path has 40 characters; 25 columns at 7 points need 105 points.
        let f = fit_label(PATH, 115.0, 9.0).unwrap();
        assert_eq!(lines(&f).len(), 1);
        assert!(f.text.starts_with("…/"), "{}", f.text);
        assert!(f.text.ends_with("held_status_q_reg[1]"), "{}", f.text);
        assert!(f.text.len() < PATH.len() + 4 && f.text != PATH);
        // More room, more segments.
        let g = fit_label(PATH, 160.0, 9.0).unwrap();
        assert!(
            g.text.chars().count() > f.text.chars().count(),
            "{}",
            g.text
        );
    }

    #[test]
    fn a_tall_cell_wraps_at_slashes_over_several_lines() {
        let f = fit_label(PATH, 110.0, 80.0).unwrap();
        let l = lines(&f);
        assert!(l.len() > 1, "{l:?}");
        // The whole path, every line but the last ends at a slash, the leaf is on the last.
        assert_eq!(f.text.replace('\n', ""), PATH);
        assert!(l[..l.len() - 1].iter().all(|x| x.ends_with('/')), "{l:?}");
        assert_eq!(*l.last().unwrap(), "held_status_q_reg[1]");
    }

    #[test]
    fn a_tall_thin_cell_is_drawn_turned() {
        let f = fit_label(PATH, 12.0, 400.0).unwrap();
        assert!(f.rotated);
        assert_eq!(f.text, PATH);
        assert!(f.w <= 12.0 && f.h <= 400.0, "{f:?}");
        // A wide cell is never turned.
        assert!(!fit_label(PATH, 400.0, 12.0).unwrap().rotated);
        // Turning is only chosen when it shows more: this leaf fits flat.
        assert!(!fit_label("x/g12", 40.0, 40.0).unwrap().rotated);
    }

    #[test]
    fn the_font_grows_with_the_cell_within_its_range() {
        let mut last = 0.0;
        for h in [9.0, 12.0, 20.0, 40.0, 80.0, 200.0] {
            let f = fit_label("x/g12", 6.0 * h, h).unwrap();
            assert!(f.size >= LABEL_MIN && f.size <= LABEL_MAX, "{f:?}");
            assert!(f.size >= last, "{h}: {} < {last}", f.size);
            last = f.size;
        }
        assert!((last - LABEL_MAX).abs() < 1e-6);
        assert!((fit_label("x/g12", 60.0, 9.0).unwrap().size - LABEL_MIN).abs() < 1e-6);
    }

    #[test]
    fn a_leaf_too_wide_keeps_its_end_after_an_ellipsis() {
        let f = fit_label("x/held_status_q_reg[12]", 50.0, 12.0).unwrap();
        assert!((f.size - LABEL_MIN).abs() < 1e-6);
        assert!(
            f.text.starts_with('…') && f.text.ends_with("[12]"),
            "{}",
            f.text
        );
        assert!(f.text.chars().count() < "held_status_q_reg[12]".chars().count());
        // Fewer than four characters of the name: nothing.
        assert_eq!(fit_label("x/held_status_q_reg9", 18.0, 12.0), None);
        for w in 1..60u8 {
            if let Some(f) = fit_label("x/held_status_q_reg[12]", f32::from(w), 12.0)
                && f.text.starts_with('…')
            {
                assert!(f.text.chars().count() > LABEL_MIN_TAIL, "{w}: {}", f.text);
            }
        }
    }

    #[test]
    fn a_too_wide_leaf_with_a_dot_is_cut_by_the_rule_of_fit_name() {
        let f = fit_label("x/held_status_q.reg_value[12]", 70.0, 12.0).unwrap();
        assert_eq!(f.text, "h….reg_value[12]");
    }

    #[test]
    fn a_label_is_never_larger_than_its_cell_and_the_fit_is_deterministic() {
        for w in [
            8.0f32, 12.0, 20.0, 33.3, 47.0, 64.0, 90.0, 140.0, 300.0, 900.0,
        ] {
            for h in [8.0f32, 10.0, 25.0, 60.0, 400.0] {
                for name in [
                    "a",
                    "ab",
                    PATH,
                    "u_core/very_long_register_name_q_reg[31]",
                    "é/ünï€ode_nämé",
                ] {
                    let f = fit_label(name, w, h);
                    assert_eq!(f, fit_label(name, w, h));
                    if let Some(f) = f {
                        assert!(f.w <= w && f.h <= h, "{name} in {w}x{h}: {f:?}");
                        assert!(f.size >= LABEL_MIN && f.size <= LABEL_MAX);
                    }
                }
            }
        }
        assert_eq!(fit_label("x/long_name", 8.0, 10.0), None);
        // A cell shorter than the smallest line draws no label.
        assert_eq!(fit_label("x/g1", 100.0, 7.5), None);
    }

    #[test]
    fn labels_are_off_unless_the_view_is_at_the_finest_level_and_sharp() {
        // The view needs level 4 while level 5 tiles of an earlier visit are cached.
        assert!(!labels_active(4, 5, true));
        assert!(!labels_active(0, 5, true));
        // At the finest level but with tiles still to come: none, so no patch of labels.
        assert!(!labels_active(5, 5, false));
        assert!(labels_active(5, 5, true));
    }

    fn cand(object: u64, x: f32, y: f32, w: f32, h: f32, text: &str) -> Candidate {
        let cell = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
        Candidate {
            rank: 1,
            object,
            area: (w * h) as i64,
            cell,
            fit: fit_label(text, w, h).unwrap(),
        }
    }

    #[test]
    fn the_priority_is_the_area_of_the_instance_not_the_rounded_screen_area() {
        // Two cells of the same instance size whose screen sizes differ by rounding: the lower
        // object wins at any camera, and shrinking or growing both by a hair does not change it.
        for jitter in [0.0, 0.0003, -0.0003] {
            let a = Candidate {
                area: 1000,
                ..cand(9, 0.0, 0.0, 60.0 + jitter, 14.0, "name_a")
            };
            let b = Candidate {
                area: 1000,
                ..cand(4, 5.0, 2.0, 60.0 - jitter, 14.0, "name_b")
            };
            let kept = place_labels(vec![a, b], LABEL_LIMIT);
            assert_eq!(kept.len(), 1);
            assert_eq!(kept[0].object, 4, "jitter {jitter}");
        }
        // A larger instance wins over a smaller one even when its screen cell is smaller.
        let big = Candidate {
            area: 5000,
            ..cand(7, 0.0, 0.0, 40.0, 14.0, "big")
        };
        let small = Candidate {
            area: 100,
            ..cand(1, 5.0, 2.0, 80.0, 14.0, "small_name")
        };
        assert_eq!(place_labels(vec![small, big], LABEL_LIMIT)[0].object, 7);
    }

    #[test]
    fn macro_names_go_before_instance_names_and_keep_the_array_index() {
        // A macro name wins over an instance name that overlaps it, whatever the areas.
        let m = Candidate {
            rank: 0,
            area: 10,
            ..cand(3, 0.0, 0.0, 120.0, 20.0, "u_mem/gen_sram[3]")
        };
        let i = Candidate {
            area: 900_000,
            ..cand(1, 10.0, 4.0, 120.0, 20.0, "u_core/some_cell")
        };
        let kept = place_labels(vec![i, m], LABEL_LIMIT);
        assert_eq!(kept.len(), 1);
        assert_eq!((kept[0].rank, kept[0].object), (0, 3));
        // A long generated name is cut at the front, the array index stays.
        let f = fit_label("top/u_memories/u_bank/gen_sram[3]", 90.0, 12.0).unwrap();
        assert!(f.text.ends_with("gen_sram[3]"), "{}", f.text);
        let f = fit_label(
            "top/u_memories/u_bank/gen_sram_with_a_long_name[3]",
            60.0,
            12.0,
        )
        .unwrap();
        assert!(f.text.ends_with("[3]"), "{}", f.text);
    }

    /// A grid of equal cells, `n` by `n`, each 30 by 12 points with a 2 point gap.
    fn grid(n: u32) -> Vec<Candidate> {
        (0..n)
            .flat_map(|i| (0..n).map(move |j| (i, j)))
            .map(|(i, j)| {
                cand(
                    u64::from(i) * 1000 + u64::from(j),
                    i as f32 * 32.0,
                    j as f32 * 14.0,
                    30.0,
                    12.0,
                    "u_reg_q",
                )
            })
            .collect()
    }

    #[test]
    fn labels_are_spread_over_the_whole_view_not_filled_from_the_middle() {
        // 1600 cells, more than the old budget of 300 labels.
        let cells = grid(40);
        let placed = place_labels(cells.clone(), LABEL_LIMIT);
        assert!(placed.len() > 300, "{}", placed.len());
        let (w, h) = (40.0 * 32.0, 40.0 * 14.0);
        let quadrant = |c: &Candidate| {
            let p = c.cell.center();
            (p.x > w / 2.0, p.y > h / 2.0)
        };
        for q in [(false, false), (true, false), (false, true), (true, true)] {
            let n = placed.iter().filter(|c| quadrant(c) == q).count();
            assert!(n > 100, "quadrant {q:?} has {n}");
        }
        // The old way, in the order of the tiles nearest the centre, would stop after 300.
        let mut by_centre = cells;
        let centre = egui::pos2(w / 2.0, h / 2.0);
        by_centre.sort_by(|a, b| {
            a.cell
                .center()
                .distance(centre)
                .total_cmp(&b.cell.center().distance(centre))
        });
        let old: Vec<&Candidate> = by_centre.iter().take(300).collect();
        assert!(
            old.iter()
                .all(|c| (c.cell.center().x - centre.x).abs() < w / 2.0)
        );
        assert!(placed.len() > old.len());
    }

    #[test]
    fn placed_labels_never_overlap() {
        // Cells that overlap each other, so their texts would.
        let mut cells = Vec::new();
        for i in 0..30u32 {
            for j in 0..20u32 {
                cells.push(cand(
                    u64::from(i) * 100 + u64::from(j),
                    i as f32 * 17.0,
                    j as f32 * 7.0,
                    40.0 + (i % 3) as f32 * 9.0,
                    12.0 + (j % 2) as f32 * 4.0,
                    "register_name_q",
                ));
            }
        }
        let placed = place_labels(cells.clone(), LABEL_LIMIT);
        assert!(placed.len() > 10 && placed.len() < cells.len());
        for (a, x) in placed.iter().enumerate() {
            for y in &placed[a + 1..] {
                assert!(
                    !x.text_box()
                        .expand(LABEL_PAD)
                        .intersects(y.text_box().expand(LABEL_PAD)),
                    "{} and {} overlap",
                    x.object,
                    y.object
                );
            }
            // The text is inside its cell.
            assert!(
                x.cell.expand(0.01).contains_rect(x.text_box()),
                "{}",
                x.object
            );
        }
        // The bigger cell wins where two compete.
        let big = cand(7, 0.0, 0.0, 80.0, 20.0, "long_name_q_reg");
        let small = cand(1, 5.0, 4.0, 40.0, 12.0, "name_q");
        let kept = place_labels(vec![small, big], LABEL_LIMIT);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].object, 7);
    }

    #[test]
    fn the_same_input_in_any_order_gives_the_same_labels() {
        let cells = grid(25);
        let base = place_labels(cells.clone(), LABEL_LIMIT);
        let key = |v: &[Candidate]| -> Vec<(u64, i32, i32)> {
            let mut k: Vec<_> = v
                .iter()
                .map(|c| (c.object, c.cell.min.x as i32, c.cell.min.y as i32))
                .collect();
            k.sort_unstable();
            k
        };
        let mut shuffled = cells;
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        for i in (1..shuffled.len()).rev() {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            shuffled.swap(i, (state >> 33) as usize % (i + 1));
        }
        assert_eq!(
            key(&base),
            key(&place_labels(shuffled.clone(), LABEL_LIMIT))
        );
        // The limit keeps the first ones of the fixed order, whatever the input order.
        let few = place_labels(shuffled, 50);
        let few_base = place_labels(grid(25), 50);
        assert_eq!(few.len(), 50);
        assert_eq!(key(&few), key(&few_base));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_ends_a_solo_only_when_no_text_field_had_the_key() {
        assert!(escape_ends_solo(true, false, true, false));
        assert!(!escape_ends_solo(false, false, true, false), "no solo");
        assert!(!escape_ends_solo(true, false, false, false), "no key");
        assert!(!escape_ends_solo(true, true, true, false), "typing");
        assert!(
            !escape_ends_solo(true, false, true, true),
            "the filter took it"
        );
    }

    #[test]
    fn the_scale_is_limited_by_half_the_fit_and_one_dbu_in_a_thousand_points() {
        let fit = 0.002;
        // Zooming out stops at half the fit.
        assert_eq!(clamp_scale(1e-9, fit), fit * 0.5);
        // The old limit (16 times the finest level) now passes.
        let old = 512.0 / 16384.0 * 16.0;
        assert_eq!(clamp_scale(old, fit), old);
        assert_eq!(clamp_scale(999.0, fit), 999.0);
        // The new maximum holds.
        assert_eq!(clamp_scale(1000.0, fit), MAX_POINTS_PER_DBU);
        assert_eq!(clamp_scale(1e6, fit), MAX_POINTS_PER_DBU);
        // Two limits that cross do not panic.
        assert_eq!(clamp_scale(5.0, 4000.0), MAX_POINTS_PER_DBU);
    }

    #[test]
    fn the_zoom_is_relative_to_the_fit() {
        assert_eq!(zoom_text(0.01, 0.01), "100%");
        assert_eq!(zoom_text(0.16, 0.01), "1600%");
        assert_eq!(zoom_text(0.005, 0.01), "50%");
        assert_eq!(zoom_text(0.0004, 0.01), "4.0%");
        assert_eq!(zoom_text(0.00999, 0.01), "100%");
        assert_eq!(zoom_text(0.000_95, 0.01), "9.5%");
        assert_eq!(zoom_text(0.000_996, 0.01), "10%");
        assert_eq!(zoom_text(0.000_994, 0.01), "9.9%");
        assert_eq!(zoom_text(1000.0, 0.01), "10000000%");
        assert_eq!(zoom_text(1.0, 0.0), "-");
        assert_eq!(zoom_text(f64::NAN, 1.0), "-");
    }

    fn canvas() -> Rect {
        Rect::from_min_size(Pos2::new(250.0, 40.0), Vec2::new(800.0, 600.0))
    }

    /// The camera at the maximum zoom, looking at the middle of a cell far from the origin.
    fn deep(at: [f64; 2]) -> Camera {
        Camera {
            center: at,
            scale: MAX_POINTS_PER_DBU,
        }
    }

    #[test]
    fn overlays_are_cut_to_the_canvas_in_f64_at_the_maximum_zoom() {
        let rect = canvas();
        let cam = deep([5_000_000.5, 3_000_000.25]);
        let k = clip_box(rect);
        let inside = |p: Pos2| {
            f64::from(p.x) >= k[0] - 1e-3
                && f64::from(p.x) <= k[2] + 1e-3
                && f64::from(p.y) >= k[1] - 1e-3
                && f64::from(p.y) <= k[3] + 1e-3
        };
        // A die from 0 to 10 million DBU: its edges are 5e9 points away; the edges that cross the
        // canvas are cut to it and the others are gone.
        let die = [0.0, 0.0, 10_000_000.0, 6_000_000.0];
        let corners: Vec<[f64; 2]> = [
            [die[0], die[1]],
            [die[2], die[1]],
            [die[2], die[3]],
            [die[0], die[3]],
        ]
        .iter()
        .map(|p| screen_point(rect, &cam, *p))
        .collect();
        assert!(corners.iter().all(|p| p[0].abs() > 1e9 || p[1].abs() > 1e9));
        for i in 0..4 {
            assert_eq!(clip_segment(corners[i], corners[(i + 1) % 4], rect), None);
        }
        // A die edge 100 DBU to the right of the camera crosses the canvas in y: 100000 points
        // away in x, outside; one 0.1 DBU to the right is at 100 points and is cut to the box.
        let near = screen_point(rect, &cam, [5_000_000.6, 0.0]);
        let far = screen_point(rect, &cam, [5_000_000.6, 6_000_000.0]);
        let seg = clip_segment(near, far, rect).unwrap();
        assert!(seg.iter().all(|p| inside(*p)), "{seg:?}");
        assert!((f64::from(seg[0].x) - (f64::from(rect.center().x) + 100.0)).abs() < 1e-2);
        assert_eq!(seg[0].x, seg[1].x);
        // A rectangle larger than the screen is the canvas and its margin, not 1e9 points.
        let big = rect_of(rect, &cam, [0, 0, 10_000_000, 6_000_000]).unwrap();
        assert_eq!(f64::from(big.min.x), k[0]);
        assert_eq!(f64::from(big.max.y), k[3]);
        // A rectangle off the canvas is gone; one around the camera is the canvas (1 DBU is
        // 1000 points, wider than the canvas) and one inside it keeps its place and size.
        assert_eq!(rect_of(rect, &cam, [0, 0, 100, 100]), None);
        let around = rect_of(rect, &cam, [5_000_000, 3_000_000, 5_000_001, 3_000_001]).unwrap();
        assert!(
            (f64::from(around.width()) - (k[2] - k[0])).abs() < 1e-2,
            "{around:?}"
        );
        let flat = Camera {
            center: [5_000_000.5, 3_000_000.25],
            scale: 100.0,
        };
        let small = rect_of(rect, &flat, [5_000_000, 3_000_000, 5_000_001, 3_000_001]).unwrap();
        assert!((small.width() - 100.0).abs() < 1e-3 && (small.height() - 100.0).abs() < 1e-3);
        // The clip is the same one segment at any zoom: a segment inside is unchanged.
        let a = [f64::from(rect.center().x), f64::from(rect.center().y)];
        let b = [a[0] + 10.0, a[1] + 5.0];
        let kept = clip_segment(a, b, rect).unwrap();
        assert_eq!((kept[0].x, kept[1].y), (a[0] as f32, b[1] as f32));
    }

    #[test]
    fn a_label_sits_on_the_canvas_at_the_maximum_zoom() {
        let rect = canvas();
        // A cell of 460 x 2720 DBU is 460000 x 2.7 million points; the camera is inside it, off
        // its middle.
        let r = [1_000_000, 2_000_000, 1_000_460, 2_002_720];
        for at in [
            [1_000_100.0, 2_000_500.0],
            [1_000_459.9, 2_002_719.0],
            [1_000_000.2, 2_000_000.1],
        ] {
            let cam = deep(at);
            let (cell, fit) = label_cell(rect, &cam, r, "core/alu/u_add_4711").unwrap();
            let k = clip_box(rect);
            // The cell is the canvas (with the margin) and the label is centred on the screen.
            assert!(
                f64::from(cell.min.x) >= k[0] && f64::from(cell.max.x) <= k[2],
                "{cell:?}"
            );
            assert!(
                f64::from(cell.min.y) >= k[1] && f64::from(cell.max.y) <= k[3],
                "{cell:?}"
            );
            assert!(rect.contains(cell.center()), "{:?}", cell.center());
            // The font is the largest, the label fits and is not outside the screen by size.
            assert_eq!(fit.size, LABEL_MAX);
            assert!(fit.w.is_finite() && fit.h.is_finite() && fit.w <= 460_000.0);
        }
        // A cell off the canvas has no label.
        assert!(label_cell(rect, &deep([1_500_000.0, 2_000_500.0]), r, "x").is_none());
    }

    #[test]
    fn a_digit_key_counts_once_without_modifiers_and_repeats() {
        use egui::{Key, Modifiers};
        let key = |key, pressed, repeat, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat,
            modifiers,
        };
        assert_eq!(
            digit_in(&[key(Key::Num1, true, false, Modifiers::NONE)]),
            Some((1, false))
        );
        assert_eq!(
            digit_in(&[key(Key::Num4, true, false, Modifiers::ALT)]),
            Some((4, true))
        );
        assert_eq!(
            digit_in(&[key(
                Key::Num4,
                true,
                false,
                Modifiers::ALT | Modifiers::SHIFT
            )]),
            None
        );
        assert_eq!(
            digit_in(&[key(Key::Num0, true, false, Modifiers::NONE)]),
            Some((10, false))
        );
        // Held: the repeats, the release, a modifier and other keys do nothing.
        assert_eq!(
            digit_in(&[key(Key::Num1, true, true, Modifiers::NONE)]),
            None
        );
        assert_eq!(
            digit_in(&[key(Key::Num1, false, false, Modifiers::NONE)]),
            None
        );
        assert_eq!(
            digit_in(&[key(Key::Num1, true, false, Modifiers::COMMAND)]),
            None
        );
        assert_eq!(digit_in(&[key(Key::F, true, false, Modifiers::NONE)]), None);
        assert_eq!(digit_in(&[]), None);
    }

    #[test]
    fn a_ruler_far_off_screen_is_clipped_in_f64() {
        // 1000 points per DBU: a ruler over 100000 DBU is 1e8 points long, and the part on the
        // canvas is still found, with ticks only where it is.
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let cam = Camera {
            center: [0.0, 0.0],
            scale: 1000.0,
        };
        let a = screen_point(rect, &cam, [-50_000.0, 0.0]);
        let b = screen_point(rect, &cam, [50_000.0, 0.0]);
        let (t0, t1) = clip_params(a, b, rect).unwrap();
        assert!(t0 > 0.0 && t1 < 1.0 && t1 > t0);
        let ticks = crate::ruler::ticks(
            100_000.0,
            crate::ruler::tick_step(cam.scale, Some(1000)),
            t0,
            t1,
        );
        assert!(!ticks.is_empty() && ticks.len() < 100, "{}", ticks.len());
        // A ruler wholly off the canvas gives nothing.
        let far = screen_point(rect, &cam, [90_000.0, 90_000.0]);
        assert!(clip_params(far, [far[0] + 5.0, far[1]], rect).is_none());
    }

    #[test]
    fn middle_drag_pans_in_every_tool() {
        let only = |primary, middle, secondary| Buttons {
            primary,
            middle,
            secondary,
        };
        for tool in [Tool::Select, Tool::Pan, Tool::Zoom, Tool::Ruler] {
            assert_eq!(
                drag_action(tool, only(false, true, false)),
                Drag::Pan,
                "{tool:?}"
            );
            // The middle button wins while the primary one is held (a ruler being drawn).
            assert_eq!(
                drag_action(tool, only(true, true, false)),
                Drag::Pan,
                "{tool:?}"
            );
        }
        // The primary button: pan, pan, rectangle, nothing (a ruler is made by clicks).
        assert_eq!(
            drag_action(Tool::Select, only(true, false, false)),
            Drag::Pan
        );
        assert_eq!(drag_action(Tool::Pan, only(true, false, false)), Drag::Pan);
        assert_eq!(
            drag_action(Tool::Zoom, only(true, false, false)),
            Drag::ZoomRect
        );
        assert_eq!(
            drag_action(Tool::Ruler, only(true, false, false)),
            Drag::None
        );
        // No button, or the secondary one with the zoom and ruler tools: nothing.
        for tool in [Tool::Zoom, Tool::Ruler] {
            assert_eq!(drag_action(tool, only(false, false, true)), Drag::None);
            assert_eq!(drag_action(tool, only(false, false, false)), Drag::None);
        }
    }

    #[test]
    fn small_drag_counts_as_click() {
        let a = Pos2::new(100.0, 100.0);
        assert!(small_drag(a, a));
        assert!(small_drag(a, Pos2::new(102.0, 102.0)));
        assert!(!small_drag(a, Pos2::new(104.0, 100.0)));
        assert!(!small_drag(a, Pos2::new(100.0, 90.0)));
        // A small drag zooms 2x at its start, or out with Alt or Shift, like a click.
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(800.0, 600.0));
        let cam = Camera {
            center: [5000.0, 7000.0],
            scale: 0.37,
        };
        let at = Pos2::new(300.0, 200.0);
        let w = to_world(rect, &cam, at);
        for (out, factor) in [(false, 2.0), (true, 0.5)] {
            let z = zoom_release(&cam, rect, at, at + Vec2::new(3.0, 1.0), out, 0.01);
            assert!((z.scale / cam.scale - factor).abs() < 1e-12);
            // The point under the click stays under the click.
            let w2 = to_world(rect, &z, at);
            assert!(
                (w2[0] - w[0]).abs() < 1e-6 && (w2[1] - w[1]).abs() < 1e-6,
                "{w:?} {w2:?}"
            );
        }
    }

    #[test]
    fn zoom_rect_fits_the_dragged_rectangle() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(800.0, 600.0));
        for scale in [0.37, 1.7, 0.0123, 91.3] {
            let cam = Camera {
                center: [12_345.6, -7_890.1],
                scale,
            };
            // Wide, tall and square drags, from any corner to any corner.
            for (a, b) in [
                (Pos2::new(100.0, 150.0), Pos2::new(500.0, 300.0)),
                (Pos2::new(600.0, 500.0), Pos2::new(650.0, 100.0)),
                (Pos2::new(200.0, 200.0), Pos2::new(300.0, 300.0)),
            ] {
                let z = zoom_release(&cam, rect, a, b, false, 1e-6);
                let (wa, wb) = (to_world(rect, &cam, a), to_world(rect, &cam, b));
                // The centre of the rectangle is the centre of the view.
                let mid = [f64::midpoint(wa[0], wb[0]), f64::midpoint(wa[1], wb[1])];
                assert!((z.center[0] - mid[0]).abs() < 1e-9 * mid[0].abs().max(1.0));
                assert!((z.center[1] - mid[1]).abs() < 1e-9 * mid[1].abs().max(1.0));
                // The rectangle now fills the view in the larger direction and fits in the other.
                let wpx = (wb[0] - wa[0]).abs() * z.scale;
                let hpx = (wb[1] - wa[1]).abs() * z.scale;
                let (fw, fh) = (
                    wpx / f64::from(rect.width()),
                    hpx / f64::from(rect.height()),
                );
                assert!((fw.max(fh) - 1.0).abs() < 1e-9, "{scale}: {fw} {fh}");
                assert!(fw <= 1.0 + 1e-9 && fh <= 1.0 + 1e-9);
                // Mapped back through the new camera, the corners are within half a point.
                let back = |w: [f64; 2]| screen_point(rect, &z, w);
                let (pa, pb) = (back(wa), back(wb));
                let c = rect.center();
                let mid_px = [f64::midpoint(pa[0], pb[0]), f64::midpoint(pa[1], pb[1])];
                assert!(
                    (mid_px[0] - f64::from(c.x)).abs() < 0.5
                        && (mid_px[1] - f64::from(c.y)).abs() < 0.5
                );
            }
        }
        // The scale is limited like the wheel: a tiny rectangle stops at the maximum zoom.
        let cam = Camera {
            center: [0.0, 0.0],
            scale: 500.0,
        };
        let z = zoom_release(
            &cam,
            rect,
            Pos2::new(300.0, 300.0),
            Pos2::new(310.0, 305.0),
            false,
            0.01,
        );
        assert_eq!(z.scale, MAX_POINTS_PER_DBU);
    }

    #[test]
    fn command_r_toggles_the_viewport_rulers() {
        use egui::{Key, Modifiers};
        let key = |key, pressed, repeat, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat,
            modifiers,
        };
        let r = |pressed, repeat, m| view_rulers_toggle_in(&[key(Key::R, pressed, repeat, m)]);
        assert!(r(true, false, Modifiers::COMMAND));
        // Plain R, a repeat, a release, Shift or Alt with it, or another key: nothing.
        assert!(!r(true, false, Modifiers::NONE));
        assert!(!r(true, true, Modifiers::COMMAND));
        assert!(!r(false, false, Modifiers::COMMAND));
        assert!(!r(true, false, Modifiers::COMMAND | Modifiers::SHIFT));
        assert!(!r(true, false, Modifiers::COMMAND | Modifiers::ALT));
        assert!(!view_rulers_toggle_in(&[key(
            Key::K,
            true,
            false,
            Modifiers::COMMAND
        )]));
        assert!(!view_rulers_toggle_in(&[]));
    }

    #[test]
    fn the_macros_row_hides_the_macro_names() {
        let mut mask = [true; crate::tiles::gpu::SLOTS];
        assert!(macro_names_shown(true, &mask));
        assert!(!macro_names_shown(false, &mask));
        mask[crate::tiles::slot_of(Kind::Macros).unwrap()] = false;
        assert!(!macro_names_shown(true, &mask));
        // The other rows do not matter.
        let mut other = [true; crate::tiles::gpu::SLOTS];
        other[crate::tiles::slot_of(Kind::Instances).unwrap()] = false;
        assert!(macro_names_shown(true, &other));
    }

    #[test]
    fn the_io_cells_row_hides_the_io_cell_names() {
        let mut mask = [true; crate::tiles::gpu::SLOTS];
        assert!(io_names_shown(true, &mask));
        assert!(!io_names_shown(false, &mask));
        mask[crate::tiles::slot_of(Kind::IoCells).unwrap()] = false;
        assert!(!io_names_shown(true, &mask));
        // The other rows do not matter.
        let mut other = [true; crate::tiles::gpu::SLOTS];
        other[crate::tiles::slot_of(Kind::Instances).unwrap()] = false;
        assert!(io_names_shown(true, &other));
    }

    #[test]
    fn middle_drag_pans_while_a_ruler_is_live() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(800.0, 600.0));
        let first = Camera {
            center: [5000.0, 7000.0],
            scale: 0.37,
        };
        let mut cam = first;
        let mut rulers = crate::ruler::Rulers::default();
        // A click at the screen point `s` starts a ruler at its world point.
        let s = Pos2::new(300.0, 200.0);
        rulers.click(to_world(rect, &cam, s));
        let start = rulers.live.unwrap().a;
        // A middle drag pans in the ruler tool.
        let b = Buttons {
            primary: false,
            middle: true,
            secondary: false,
        };
        assert_eq!(drag_action(Tool::Ruler, b), Drag::Pan);
        // The pan moves the camera by the drag delta, as the pan tool does, and the pointer
        // moves with the drag.
        let delta = Vec2::new(40.0, -25.0);
        cam.center[0] -= f64::from(delta.x) / cam.scale;
        cam.center[1] += f64::from(delta.y) / cam.scale;
        rulers.follow(to_world(rect, &cam, s + delta));
        let live = rulers.live.unwrap();
        // The start did not move; the end is the world point under the pointer in the new view,
        // which is the point that was under the pointer before the pan.
        assert_eq!(live.a, start);
        let before = to_world(rect, &first, s);
        assert!((live.b[0] - before[0]).abs() < 1e-6 && (live.b[1] - before[1]).abs() < 1e-6);
        // The ruler is still live and not fixed by the pan.
        assert_eq!(rulers.done.len(), 0);
    }

    /// A tile of the grid of the fixture: 4 tiles of 1000 DBU in a 2000 x 2000 world, each with
    /// the vector and the name of every macro that touches it, as the builder writes them.
    fn grid_tile(x: u32, y: u32, macros: &[(u64, [i32; 4], &str)]) -> sc_tiles::Tile {
        let (xi, yi) = (i32::try_from(x).unwrap(), i32::try_from(y).unwrap());
        let b = [xi * 1000, yi * 1000, (xi + 1) * 1000, (yi + 1) * 1000];
        let touch: Vec<_> = macros
            .iter()
            .filter(|(_, r, _)| r[0] < b[2] && r[2] > b[0] && r[1] < b[3] && r[3] > b[1])
            .collect();
        sc_tiles::Tile {
            id: sc_tiles::TileId { z: 1, x, y },
            vectors: vec![(
                Layer::MACROS,
                touch
                    .iter()
                    .map(|(o, r, _)| sc_tiles::Feature {
                        layer: Layer::MACROS,
                        object: *o,
                        rect: *r,
                    })
                    .collect(),
            )],
            rasters: vec![],
            labels: touch
                .iter()
                .map(|(o, _, n)| (*o, (*n).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn a_macro_that_spans_tiles_gets_exactly_one_name_in_its_visible_part() {
        // A 2 x 2 grid of macros of 900 x 900 DBU that each span two tiles: macro 1 over the
        // tiles (0,0) and (1,0), 2 over (0,1) and (1,1), 3 over (1,0) and (1,1), 4 over (0,0)
        // and (0,1) (the lower left corner of each is in the first tile of its pair).
        let macros: [(u64, [i32; 4], &str); 4] = [
            (1, [550, 50, 1450, 950], "m/one"),
            (2, [550, 1050, 1450, 1950], "m/two"),
            (3, [1550, 550, 1950, 1450], "m/three"),
            (4, [50, 550, 450, 1450], "m/four"),
        ];
        let tiles: Vec<_> = [(0, 0), (1, 0), (0, 1), (1, 1)]
            .iter()
            .map(|(x, y)| grid_tile(*x, *y, &macros))
            .collect();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        // 0.3 points per DBU: the macros are 270 points wide, so their names fit.
        for (centre, planned) in [
            // Everything in view, every tile drawn.
            ([1000.0, 1000.0], vec![0, 1, 2, 3]),
            // Only the right column: the lower left corners of macros 1 and 2 are not drawn.
            ([1500.0, 1000.0], vec![1, 3]),
            // Only the upper right tile.
            ([1500.0, 1500.0], vec![3]),
            // Only the lower right tile, then the upper left one.
            ([1500.0, 500.0], vec![1]),
            ([500.0, 1500.0], vec![2]),
        ] {
            let cam = Camera {
                center: centre,
                scale: 0.3,
            };
            let mut seen = std::collections::BTreeSet::new();
            let mut cands = Vec::new();
            for i in &planned {
                collect_names(
                    &tiles[*i],
                    rect,
                    &cam,
                    [true, false],
                    false,
                    &mut seen,
                    &mut cands,
                );
            }
            // Which macros have a cell on the canvas where their name fits: every macro that
            // touches a drawn tile and whose visible part is big enough.
            let mut got: Vec<u64> = cands.iter().map(|c| c.object).collect();
            got.sort_unstable();
            let mut want: Vec<u64> = macros
                .iter()
                .filter(|(o, r, n)| {
                    planned
                        .iter()
                        .any(|i| tiles[*i].labels.iter().any(|l| l.0 == *o))
                        && label_cell(rect, &cam, *r, n).is_some()
                })
                .map(|m| m.0)
                .collect();
            want.sort_unstable();
            assert_eq!(got, want, "centre {centre:?} tiles {planned:?}");
            // Exactly one name per macro, never two.
            let mut dedup = got.clone();
            dedup.dedup();
            assert_eq!(got, dedup, "{centre:?}");
            assert!(!got.is_empty(), "{centre:?}");
        }
        // The case that was broken: macro 1 with only the tile that does not hold its lower left
        // corner drawn has its name.
        let cam = Camera {
            center: [1500.0, 500.0],
            scale: 0.3,
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut cands = Vec::new();
        collect_names(
            &tiles[1],
            rect,
            &cam,
            [true, false],
            false,
            &mut seen,
            &mut cands,
        );
        assert!(cands.iter().any(|c| c.object == 1));
        // With the Macros names off, nothing.
        let mut none = Vec::new();
        collect_names(
            &tiles[1],
            rect,
            &cam,
            [false, false],
            false,
            &mut std::collections::BTreeSet::new(),
            &mut none,
        );
        assert_eq!(none.len(), 0);
    }

    #[test]
    fn the_tool_switch_and_esc_drop_the_live_ruler_but_not_the_fixed_ones() {
        let make = || {
            let mut r = crate::ruler::Rulers::default();
            r.click([0.0, 0.0]);
            r.click([10.0, 0.0]);
            r.follow([10.0, 5.0]);
            r
        };
        // Esc with the ruler tool and no text field: the live ruler goes, the fixed one stays.
        let mut r = make();
        assert!(live_ruler_ends(Tool::Ruler, true, false));
        r.esc();
        assert_eq!((r.done.len(), r.live), (1, None));
        // Esc in a text field leaves the ruler alone, so does no key.
        assert!(!live_ruler_ends(Tool::Ruler, true, true));
        assert!(!live_ruler_ends(Tool::Ruler, false, false));
        // Taking another tool drops the live ruler whatever the keyboard does.
        for tool in [Tool::Select, Tool::Pan, Tool::Zoom] {
            let mut r = make();
            assert!(live_ruler_ends(tool, false, true));
            r.esc();
            assert_eq!((r.done.len(), r.live), (1, None), "{tool:?}");
        }
    }

    #[test]
    fn a_row_of_abutting_macros_all_get_their_name_shortened() {
        // Eight macros of 300 x 200 DBU side by side with no gap, at 0.3 points per DBU: each is
        // 90 x 60 points, and the name fits only cut to its end. The text box of a name is as wide
        // as its macro, so with the padding the boxes of neighbours touch; macros do not overlap,
        // so every one still gets its name.
        let macros: Vec<(u64, [i32; 4], String)> = (0..8)
            .map(|i| {
                (
                    i as u64 + 1,
                    [i * 300, 0, (i + 1) * 300, 200],
                    format!("top/u_memories/u_bank/gen_column[{i}].i_column"),
                )
            })
            .collect();
        let tile = sc_tiles::Tile {
            id: sc_tiles::TileId { z: 1, x: 0, y: 0 },
            vectors: vec![(
                Layer::MACROS,
                macros
                    .iter()
                    .map(|(o, r, _)| sc_tiles::Feature {
                        layer: Layer::MACROS,
                        object: *o,
                        rect: *r,
                    })
                    .collect(),
            )],
            rasters: vec![],
            labels: macros.iter().map(|(o, _, n)| (*o, n.clone())).collect(),
        };
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 400.0));
        let cam = Camera {
            center: [1200.0, 100.0],
            scale: 0.3,
        };
        let mut cands = Vec::new();
        collect_names(
            &tile,
            rect,
            &cam,
            [true, false],
            false,
            &mut std::collections::BTreeSet::new(),
            &mut cands,
        );
        assert_eq!(cands.len(), 8, "every macro has a name that fits");
        // The names are cut: the longest is shorter than the full path.
        assert!(cands.iter().all(|c| c.fit.size >= LABEL_MIN));
        assert!(
            cands.iter().all(|c| c.fit.text.contains('\u{2026}')),
            "cut names"
        );
        let kept = place_labels(cands, LABEL_LIMIT);
        let mut objects: Vec<u64> = kept.iter().map(|c| c.object).collect();
        objects.sort_unstable();
        assert_eq!(objects, (1..=8).collect::<Vec<u64>>());
        // Each label is inside its own macro.
        for k in &kept {
            assert!(k.cell.contains_rect(k.text_box()), "{k:?}");
        }
        // An instance name that collides with a macro name is the one dropped.
        let mut cands2 = Vec::new();
        collect_names(
            &tile,
            rect,
            &cam,
            [true, false],
            false,
            &mut std::collections::BTreeSet::new(),
            &mut cands2,
        );
        let inst = Candidate {
            rank: 1,
            area: 1_000_000_000,
            ..cands2[0].clone()
        };
        let mut all = cands2;
        all.push(Candidate { object: 99, ..inst });
        let kept = place_labels(all, LABEL_LIMIT);
        assert_eq!(kept.iter().filter(|c| c.rank == 0).count(), 8);
        assert_eq!(kept.iter().filter(|c| c.rank == 1).count(), 0);
    }

    #[test]
    fn shift_wheel_zooms_like_the_plain_wheel() {
        use egui::Modifiers;
        let none = Modifiers::NONE;
        let shift = Modifiers::SHIFT;
        // The plain wheel: the vertical delta; a horizontal scroll is not a zoom.
        assert_eq!(wheel_zoom_delta(Vec2::new(0.0, 12.0), none), 12.0);
        assert_eq!(wheel_zoom_delta(Vec2::new(7.0, 0.0), none), 0.0);
        assert_eq!(wheel_zoom_delta(Vec2::new(3.0, 5.0), none), 5.0);
        // Shift turns the wheel into a horizontal scroll: the delta in x is the zoom.
        assert_eq!(wheel_zoom_delta(Vec2::new(7.0, 0.0), shift), 7.0);
        assert_eq!(wheel_zoom_delta(Vec2::new(-4.0, 0.0), shift), -4.0);
        // When y is there (a trackpad, or a platform that keeps it), y is used.
        assert_eq!(wheel_zoom_delta(Vec2::new(3.0, 5.0), shift), 5.0);
        assert_eq!(wheel_zoom_delta(Vec2::new(0.0, 5.0), shift), 5.0);
        assert_eq!(wheel_zoom_delta(Vec2::ZERO, shift), 0.0);
        // Other modifiers do not change the plain behaviour.
        assert_eq!(wheel_zoom_delta(Vec2::new(7.0, 0.0), Modifiers::ALT), 0.0);
    }

    /// The clock tree and the rule check layers both on, at far zoom, at the sizes of the owner's
    /// canvas: the arrival legend, the scale bar and the legend of the bins are all drawn, each
    /// inside the canvas and none over another.
    #[test]
    fn the_hud_lays_out_the_clock_tree_and_drc_legends_without_overlap() {
        let (mut c, _dir, _running) = crate::timing::tests::connected();
        c.ctree.sync_build(Some(3));
        c.ctree.trees = Some(
            serde_json::from_value::<crate::ctree::wire::Report>(serde_json::json!({"trees": [
                {"tree": 0, "root": "clk", "clocks": [], "levels": 1, "sinks": 1, "gates": 0,
                 "buffers": 0, "inverters": 0}]}))
            .unwrap()
            .trees,
        );
        c.drc.set_scope(crate::drc::wire::Scope::Wiring);
        c.drc.set_state(
            crate::drc::wire::Scope::Wiring,
            crate::timing::wire::StateWire {
                state: "ready".into(),
                build: Some(1),
                ..crate::timing::wire::StateWire::default()
            },
            0.0,
        );
        // Far zoom: the bins and their legend.
        c.cam.scale = 1e-4;
        for (w, h) in [(1100.0, 450.0), (900.0, 450.0)] {
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            let ctx = egui::Context::default();
            let mut placed = Vec::new();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(area),
                    ..egui::RawInput::default()
                },
                |ui| {
                    let style = crate::view_style::overlay_style(ui.ctx());
                    placed = hud(ui, area, &mut c, style, 0);
                },
            );
            out.textures_delta.clear();
            assert_eq!(placed.len(), 3, "legend, scale bar, bins at {w} x {h}");
            for (i, a) in placed.iter().enumerate() {
                assert!(
                    area.contains_rect(*a),
                    "{a:?} is outside the canvas at {w} x {h}"
                );
                for b in &placed[i + 1..] {
                    assert!(!a.intersects(*b), "{a:?} and {b:?} overlap at {w} x {h}");
                }
            }
        }
    }

    /// One selection: a click on nothing clears the picked cell and the selected hierarchies, with
    /// the Select tool and with the Select hierarchy tool; Cmd held keeps both.
    #[test]
    fn a_click_on_nothing_clears_the_cell_pick_and_the_hierarchy_selection() {
        let (mut c, _dir, _running) = crate::timing::tests::connected();
        // Far from the design: nothing is under the pointer.
        c.cam.center = [1.0e9, 1.0e9];
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let plan = c.core.plan(&c.cam, [800.0, 600.0], 1.0, 0.0);
        let clears = |asks: &[crate::hier::Ask]| {
            asks.iter().any(
                |a| matches!(a, crate::hier::Ask::Select { params, .. } if params["op"] == "clear"),
            )
        };
        for tool in [Tool::Select, Tool::SelectHierarchy] {
            for (mods, kept) in [
                (egui::Modifiers::NONE, false),
                (egui::Modifiers::COMMAND, true),
            ] {
                c.pick = Some(crate::model::Pick {
                    kind: "instance".into(),
                    id: 7,
                    rect: None,
                });
                c.hier.colours.selection = vec![3];
                let _ = c.hier.tick(0.0);
                do_pick(
                    &mut c,
                    rect,
                    Pos2::new(400.0, 300.0),
                    1.0,
                    &plan,
                    mods,
                    tool,
                );
                let asks = c.hier.tick(0.0);
                assert_eq!(
                    c.pick.is_some(),
                    kept,
                    "{tool:?} {mods:?}: the cell pick is kept only with Cmd"
                );
                assert_eq!(
                    clears(&asks),
                    !kept,
                    "{tool:?} {mods:?}: the hierarchy selection is cleared unless Cmd"
                );
            }
        }
    }

    /// A source of one layout tile (an instance over the centre of the view) and one marker tile
    /// of the rule check group `drc-wiring-1`, for the picking tests.
    struct PickSrc {
        layout: Vec<u8>,
        drc: Vec<u8>,
    }

    impl crate::tiles::source::TileSource for PickSrc {
        fn get(&self, _: &str, _: u16, _: sc_tiles::TileId) -> Result<Option<Vec<u8>>, String> {
            Ok(Some(self.layout.clone()))
        }
        fn get_named(
            &self,
            _: &str,
            group: &str,
            _: sc_tiles::TileId,
        ) -> Result<Option<Vec<u8>>, String> {
            assert_eq!(group, "drc-wiring-1");
            Ok(Some(self.drc.clone()))
        }
    }

    /// N6: with the Select hierarchy tool, a click on a shown, selectable rule check marker picks
    /// the marker and asks nothing of the hierarchy, though a cell of a hierarchy is under it.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one scene: the tiles, the layer state and the click"
    )]
    fn a_shown_marker_wins_over_the_hierarchy_tool() {
        use sc_tiles::{Feature, Kind, Layer, Tile, TileId, World};
        let (mut c, _dir, _running) = crate::timing::tests::connected();
        let inst = Layer {
            kind: Kind::Instances,
            tech: Layer::NONE,
        };
        let layout = sc_tiles::encode(&Tile {
            id: TileId { z: 0, x: 0, y: 0 },
            vectors: vec![(
                inst,
                vec![Feature {
                    layer: inst,
                    object: (2u64 << 56) | 1,
                    rect: [249_000, 249_000, 251_000, 251_000],
                }],
            )],
            rasters: vec![],
            labels: vec![],
        });
        let drc = sc_tiles::drc::encode(&sc_tiles::drc::DrcTile {
            id: None,
            markers: vec![sc_tiles::drc::Marker {
                id: 7,
                rule: 3,
                layer: 0,
                rect: [249_900, 249_900, 250_100, 250_100],
            }],
            bin: 0,
            bins: vec![],
        });
        let world = World {
            origin: [0, 0],
            log2_side: 20,
            zmax: 6,
        };
        let meta = crate::tiles::ClientMeta {
            dbu_per_micron: Some(1000),
            cid: c.cid(),
            world,
            die: None,
            groups: vec![sc_tiles::PLACEMENT],
            tech: Vec::new(),
            tech_cut: Vec::new(),
            tech_dir: Vec::new(),
            tech_routing: Vec::new(),
            tech_kinds: Vec::new(),
            sizes: Vec::new(),
            counts: Vec::new(),
            group_bytes: Vec::new(),
            notes: Vec::new(),
        };
        c.core = crate::tiles::Core::new(
            std::sync::Arc::new(PickSrc { layout, drc }),
            meta,
            2,
            1 << 26,
            crate::testwait::repaint(),
        );
        c.drc.set_scope(crate::drc::wire::Scope::Wiring);
        c.drc.set_state(
            crate::drc::wire::Scope::Wiring,
            crate::timing::wire::StateWire {
                state: "ready".into(),
                build: Some(1),
                ..crate::timing::wire::StateWire::default()
            },
            0.0,
        );
        c.drc.layer_on = true;
        assert!(crate::drc::tilelayer::layer_on(&c.drc));
        // 0.01 points a DBU: 10 points a µm, the markers and not the bins.
        c.cam = crate::tiles::Camera {
            center: [250_000.0, 250_000.0],
            scale: 0.01,
        };
        c.core
            .set_lazy(crate::tiles::DRC_GROUP, Some("drc-wiring-1"));
        c.core
            .set_groups(&[sc_tiles::PLACEMENT, crate::tiles::DRC_GROUP]);
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 400.0));
        let mut plan = c.core.plan(&c.cam, [400.0, 400.0], 1.0, 0.0);
        let mut t = 0;
        crate::testwait::until("the tiles of the placement and the rule check", || {
            t += 1;
            c.core.poll(f64::from(t));
            plan = c.core.plan(&c.cam, [400.0, 400.0], 1.0, f64::from(t));
            let loaded = |g: u16, c: &mut Connected| {
                plan.draws
                    .iter()
                    .any(|d| d.group == g && c.core.loaded(g, d.source).is_some())
            };
            (loaded(sc_tiles::PLACEMENT, &mut c) && loaded(crate::tiles::DRC_GROUP, &mut c))
                .then_some(())
        });
        let centre = Pos2::new(200.0, 200.0);
        assert!(
            cell_row_at(&mut c, rect, centre, 1.0, &plan).is_some(),
            "a cell is under the marker"
        );
        let _ = c.hier.tick(0.0);
        do_pick(
            &mut c,
            rect,
            centre,
            1.0,
            &plan,
            egui::Modifiers::NONE,
            Tool::SelectHierarchy,
        );
        assert_eq!(
            c.drc.pick.as_ref().map(|p| p.id),
            Some(7),
            "the marker is picked"
        );
        let asks = c.hier.tick(0.0);
        assert!(
            !asks.iter().any(|a| matches!(
                a,
                crate::hier::Ask::Owner { .. } | crate::hier::Ask::Select { .. }
            )),
            "the hierarchy tool asked nothing: {asks:?}"
        );
    }
}
