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
use sc_tiles::Layer;

use crate::app::Tool;
use crate::model::Connected;
use crate::session::Link;
use crate::tiles::gpu::{TileCallback, styles};
use crate::tiles::{Camera, Plan, pick};

const SELECTION: Color32 = Color32::from_rgb(240, 106, 82);

fn to_screen(rect: Rect, cam: &Camera, w: [f64; 2]) -> Pos2 {
    Pos2::new(
        rect.center().x + ((w[0] - cam.center[0]) * cam.scale) as f32,
        rect.center().y - ((w[1] - cam.center[1]) * cam.scale) as f32,
    )
}

fn to_world(rect: Rect, cam: &Camera, p: Pos2) -> [f64; 2] {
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

/// What the canvas tells the shell.
#[derive(Default)]
pub struct Out {
    /// The pointer in DBU.
    pub pointer: Option<[f64; 2]>,
}

fn rect_of(rect: Rect, cam: &Camera, r: [i32; 4]) -> Rect {
    let a = to_screen(rect, cam, [f64::from(r[0]), f64::from(r[1])]);
    let b = to_screen(rect, cam, [f64::from(r[2]), f64::from(r[3])]);
    Rect::from_two_pos(a, b)
}

/// Draws the canvas into `ui` and handles its input. `fit` asks for the camera that fits the die.
#[allow(
    clippy::too_many_lines,
    reason = "one frame: camera, tiles, overlays and picking in order"
)]
pub fn show(ui: &mut egui::Ui, c: &mut Connected, tool: Tool, fit: bool) -> Out {
    let ctx = ui.ctx().clone();
    let ppp = f64::from(ctx.pixels_per_point());
    let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let view_pts = rect.size();
    let view_px = [f64::from(view_pts.x) * ppp, f64::from(view_pts.y) * ppp];
    let world = c.core.world();
    let zmax_scale = world.px_per_dbu(world.zmax) / ppp;

    if (!c.fitted || fit) && view_pts.x > 10.0 && view_pts.y > 10.0 {
        c.fit = fit_camera(c.die(), view_pts);
        c.cam = c.fit;
        c.fitted = true;
    }

    // Camera.
    let pans = resp.dragged() && matches!(tool, Tool::Pan | Tool::Select);
    if pans {
        let d = resp.drag_delta();
        c.cam.center[0] -= f64::from(d.x) / c.cam.scale;
        c.cam.center[1] += f64::from(d.y) / c.cam.scale;
    }
    let zoom_at = |c: &mut Connected, factor: f64, at: Pos2| {
        let before = to_world(rect, &c.cam, at);
        // `max` then `min` never panics, whatever the two limits are.
        c.cam.scale = (c.cam.scale * factor)
            .max(c.fit.scale * 0.5)
            .min(zmax_scale * 16.0);
        let after = to_world(rect, &c.cam, at);
        c.cam.center[0] += before[0] - after[0];
        c.cam.center[1] += before[1] - after[1];
    };
    if resp.hovered() {
        let (scroll, zoom, ptr) = ui.input(|i| {
            (
                i.smooth_scroll_delta.y,
                i.zoom_delta(),
                i.pointer.hover_pos(),
            )
        });
        let factor = (f64::from(scroll) * 0.0015).exp() * f64::from(zoom);
        if (factor - 1.0).abs() > 1e-6 {
            zoom_at(c, factor, ptr.unwrap_or(rect.center()));
        }
    }
    if tool == Tool::Zoom
        && resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let out = ui.input(|i| i.modifiers.alt || i.modifiers.shift);
        zoom_at(c, if out { 0.5 } else { 2.0 }, p);
    }

    // Tiles.
    let now = ctx.input(|i| i.time);
    c.core.poll(now);
    let plan = c.core.plan(&c.cam, view_px, ppp, now);
    let work = c.core.take_gpu_work();
    let st = style_for(&ctx);
    let role = |r: ObjectRole| st.object(r).stroke.color;
    ui.painter()
        .rect_filled(rect, 0.0, Color32::from_rgb(18, 18, 22));
    ui.painter().add(egui::Shape::Callback(
        egui_wgpu::Callback::new_paint_callback(
            rect,
            TileCallback {
                world,
                work,
                draws: plan.draws.clone(),
                scale: (c.cam.scale * ppp) as f32,
                view: [view_px[0].round() as f32, view_px[1].round() as f32],
                mask: c.mask,
                styles: styles(
                    role(ObjectRole::Row),
                    role(ObjectRole::Bound),
                    role(ObjectRole::Cell),
                    role(ObjectRole::Macro),
                    role(ObjectRole::Timing),
                ),
            },
        ),
    ));

    let painter = ui.painter_at(rect);
    // The die.
    let die = c.die();
    let pts: Vec<Pos2> = [
        [die[0], die[1]],
        [die[2], die[1]],
        [die[2], die[3]],
        [die[0], die[3]],
    ]
    .iter()
    .map(|p| to_screen(rect, &c.cam, *p))
    .collect();
    painter.add(egui::Shape::closed_line(
        pts,
        Stroke::new(1.0, role(ObjectRole::Die)),
    ));
    // The net overlay and the selection.
    if let Some(h) = &c.highlight {
        for r in &h.rects {
            let b = rect_of(rect, &c.cam, *r).expand(1.0);
            painter.rect_stroke(
                b,
                0.0,
                Stroke::new(2.0, Color32::from_rgb(255, 214, 10)),
                egui::StrokeKind::Outside,
            );
        }
    }
    if let Some(r) = c.pick.as_ref().and_then(|p| p.rect) {
        painter.rect_stroke(
            rect_of(rect, &c.cam, r).expand(2.0),
            0.0,
            Stroke::new(2.0, SELECTION),
            egui::StrokeKind::Outside,
        );
    }
    if c.labels && plan.z == world.zmax {
        labels(c, &painter, rect, &plan);
    }

    // Picking.
    if tool == Tool::Select
        && resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        do_pick(c, rect, p, ppp, &plan);
    }

    state_banner(&painter, rect, c, &plan);
    let hover = resp.hover_pos().map(|p| to_world(rect, &c.cam, p));
    let busy = {
        let (q, f) = c.core.pyramid().fetcher.counts();
        q + f > 0 || c.core.staging_cid().is_some()
    };
    if busy {
        ctx.request_repaint_after(Duration::from_millis(16));
    }
    Out { pointer: hover }
}

/// The largest and the smallest font of an instance label, in points.
const LABEL_MAX: f32 = 9.0;
const LABEL_MIN: f32 = 7.0;
/// The width of a monospace character over its font size.
const LABEL_ASPECT: f32 = 0.6;

/// What to draw in an instance cell.
#[derive(Debug, PartialEq)]
struct LabelFit {
    text: String,
    size: f32,
}

/// The label of an instance in a cell of `cell_w` by `cell_h` points: the last segment of its
/// path (brackets of a bus or an array stay), at 9 points, smaller down to 7 if it is too wide,
/// then cut to `…` and the end of the name. `None` when not even that fits. The result is never
/// wider than the cell.
fn fit_label(path: &str, cell_w: f32, cell_h: f32) -> Option<LabelFit> {
    if cell_h < LABEL_MAX {
        return None;
    }
    let leaf = path
        .rsplit('/')
        .next()
        .filter(|l| !l.is_empty())
        .unwrap_or(path);
    let n = leaf.chars().count();
    if n == 0 {
        return None;
    }
    let width = |chars: usize, size: f32| chars as f32 * LABEL_ASPECT * size;
    // A little room so that rounding never pushes a glyph over the edge.
    let room = cell_w - 1.0;
    if width(n, LABEL_MAX) <= room {
        return Some(LabelFit {
            text: leaf.to_owned(),
            size: LABEL_MAX,
        });
    }
    let size = room / (n as f32 * LABEL_ASPECT);
    if size >= LABEL_MIN {
        return Some(LabelFit {
            text: leaf.to_owned(),
            size,
        });
    }
    // The end of the name tells the registers of a bank apart, so the start is what goes.
    let keep = (room / (LABEL_ASPECT * LABEL_MIN)).floor() as usize;
    if keep < 2 {
        return None;
    }
    let tail: String = leaf.chars().skip(n - (keep - 1)).collect();
    Some(LabelFit {
        text: format!("…{tail}"),
        size: LABEL_MIN,
    })
}

#[allow(
    clippy::many_single_char_names,
    reason = "c is the connection, n a count"
)]
fn labels(c: &mut Connected, painter: &egui::Painter, rect: Rect, plan: &Plan) {
    let mut n = 0;
    let zmax = c.core.world().zmax;
    for d in &plan.draws {
        if d.source.z != zmax || d.source != d.area {
            continue;
        }
        let Some(l) = c.core.loaded(d.source) else {
            continue;
        };
        let Some(insts) = l.tile.vectors.iter().find(|v| v.0 == Layer::Instances) else {
            continue;
        };
        for (obj, text) in &l.tile.labels {
            let Ok(i) = insts.1.binary_search_by_key(obj, |f| f.object) else {
                continue;
            };
            let b = rect_of(rect, &c.cam, insts.1[i].rect);
            if !rect.intersects(b) {
                continue;
            }
            let Some(fit) = fit_label(text, b.width(), b.height()) else {
                continue;
            };
            // The text fits the cell by its size; the clip is a second guard.
            painter
                .with_clip_rect(b.intersect(painter.clip_rect()))
                .text(
                    b.center(),
                    Align2::CENTER_CENTER,
                    fit.text,
                    FontId::monospace(fit.size),
                    Color32::WHITE,
                );
            n += 1;
            if n >= 300 {
                return;
            }
        }
    }
}

#[allow(
    clippy::many_single_char_names,
    reason = "c is the connection, p the pointer, w the world point"
)]
fn do_pick(c: &mut Connected, rect: Rect, p: Pos2, ppp: f64, plan: &Plan) {
    let w = to_world(rect, &c.cam, p);
    let world = c.core.world();
    let tol = 3.0 / (c.cam.scale * ppp);
    for d in &plan.draws {
        let b = d.area.bounds(&world);
        if w[0] < b[0] as f64 || w[0] >= b[2] as f64 || w[1] < b[1] as f64 || w[1] >= b[3] as f64 {
            continue;
        }
        let Some(l) = c.core.loaded(d.source) else {
            continue;
        };
        if let Some(f) = pick(&l.tile, w, tol) {
            c.select_feature(f.object, f.rect);
            return;
        }
    }
    c.pick = None;
    c.props = None;
    c.highlight = None;
}

/// Says in the corner what the connection and the content id are doing.
fn state_banner(painter: &egui::Painter, rect: Rect, c: &Connected, plan: &Plan) {
    let shared = c.session.shared();
    let mut lines: Vec<(String, Color32)> = Vec::new();
    if let Link::Down(why) = &shared.link {
        lines.push((
            format!("Disconnected: {why}. The tiles in memory stay; reconnecting."),
            Color32::from_rgb(255, 120, 90),
        ));
    }
    if c.core.staging_cid().is_some() {
        lines.push((
            "Updating the view...".into(),
            Color32::from_rgb(255, 214, 10),
        ));
    }
    if !plan.no_hole {
        lines.push(("Loading tiles...".into(), Color32::from_gray(170)));
    }
    let mut y = rect.top() + 8.0;
    for (text, color) in lines {
        let galley = painter.layout_no_wrap(text, FontId::proportional(12.5), color);
        let r = Rect::from_min_size(
            Pos2::new(rect.left() + 10.0, y),
            galley.size() + Vec2::new(12.0, 6.0),
        );
        painter.rect_filled(r, 4.0, Color32::from_black_alpha(170));
        painter.galley(r.min + Vec2::new(6.0, 3.0), galley, color);
        y += r.height() + 4.0;
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn a_long_path_gives_its_last_segment_and_brackets_stay() {
        let f = fit_label("core/fpu/held_status_q_reg[1]", 400.0, 12.0).unwrap();
        assert_eq!(f.text, "held_status_q_reg[1]");
        assert!((f.size - LABEL_MAX).abs() < 1e-6);
        let f = fit_label("g4558", 100.0, 10.0).unwrap();
        assert_eq!(f.text, "g4558");
        // No path separator, or a trailing one: the whole name.
        assert_eq!(fit_label("plain", 100.0, 10.0).unwrap().text, "plain");
        assert_eq!(fit_label("a/b/", 100.0, 10.0).unwrap().text, "a/b/");
    }

    #[test]
    fn a_leaf_that_is_too_wide_shrinks_down_to_the_minimum() {
        // 20 characters need 108 points at 9 and 84 at 7.
        let f = fit_label("x/held_status_q_reg1", 95.0, 12.0).unwrap();
        assert_eq!(f.text, "held_status_q_reg1");
        assert!(f.size < LABEL_MAX && f.size >= LABEL_MIN, "{}", f.size);
        let w = f.text.chars().count() as f32 * LABEL_ASPECT * f.size;
        assert!(w <= 95.0, "{w}");
    }

    #[test]
    fn a_leaf_still_too_wide_keeps_the_end_after_an_ellipsis() {
        let f = fit_label("x/held_status_q_reg[12]", 50.0, 12.0).unwrap();
        assert!((f.size - LABEL_MIN).abs() < 1e-6);
        assert!(
            f.text.starts_with('…') && f.text.ends_with("reg[12]".split_at(3).1),
            "{}",
            f.text
        );
        assert!(f.text.ends_with("[12]"), "{}", f.text);
        assert!(f.text.chars().count() < "held_status_q_reg[12]".chars().count());
    }

    #[test]
    fn a_label_is_never_wider_than_its_cell_and_a_tiny_cell_has_none() {
        for w in [8.0f32, 12.0, 20.0, 33.3, 47.0, 64.0, 90.0, 140.0, 300.0] {
            for name in [
                "a",
                "ab",
                "u_core/very_long_register_name_q_reg[31]",
                "é/ünï€ode_nämé",
            ] {
                if let Some(f) = fit_label(name, w, 10.0) {
                    let width = f.text.chars().count() as f32 * LABEL_ASPECT * f.size;
                    assert!(width <= w, "{name} in {w}: {width} ({:?})", f);
                    assert!(f.size >= LABEL_MIN - 1e-6 && f.size <= LABEL_MAX);
                }
            }
        }
        assert_eq!(fit_label("x/long_name", 8.0, 10.0), None);
        // A cell shorter than the largest font draws no label.
        assert_eq!(fit_label("x/g1", 100.0, 8.9), None);
    }
}
