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

use sc_tiles::Layer;

use crate::app::Tool;
use crate::model::Connected;
use crate::session::Link;
use crate::tiles::gpu::{TileCallback, placement_styles};
use crate::tiles::{Camera, Plan, pick};

/// A world point on the screen in points, in f64: at 1000 points per DBU a die edge is about
/// 1e8 points away, which an f32 `Pos2` would not hold to a point.
fn screen_point(rect: Rect, cam: &Camera, w: [f64; 2]) -> [f64; 2] {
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
    (t0 <= t1).then(|| {
        let at = |t: f64| Pos2::new((a[0] + t * d[0]) as f32, (a[1] + t * d[1]) as f32);
        [at(t0), at(t1)]
    })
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

/// The digit key pressed in `events` without a modifier and not as a key repeat: 1 to 9, and 10
/// for `0`. Holding a key sends repeats, which must not flip the layers again.
fn digit_in(events: &[egui::Event]) -> Option<u8> {
    use egui::Key::{Num0, Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9};
    let keys = [Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9, Num0];
    events.iter().find_map(|e| match e {
        egui::Event::Key {
            key,
            pressed: true,
            repeat: false,
            modifiers,
            ..
        } if modifiers.is_none() => keys.iter().position(|k| k == key).map(|i| i as u8 + 1),
        _ => None,
    })
}

/// What the canvas tells the shell.
#[derive(Default)]
pub struct Out {
    /// The pointer in DBU.
    pub pointer: Option<[f64; 2]>,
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
fn rect_of(rect: Rect, cam: &Camera, r: [i32; 4]) -> Option<Rect> {
    visible(screen_box(rect, cam, r), rect)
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
    // The viewport the paint callback gets: the camera, the scissors and the shader share it.
    let (origin_px, size_px) = crate::tiles::gpu::viewport_px(rect, ppp as f32);
    let view_px = [f64::from(size_px[0]), f64::from(size_px[1])];
    let world = c.core.world();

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
        c.cam.scale = clamp_scale(c.cam.scale * factor, c.fit.scale);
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

    // The number keys toggle a routing layer with the cut above it, unless a text field has the
    // keyboard.
    if !ctx.egui_wants_keyboard_input()
        && let Some(key) = ctx.input(|i| digit_in(&i.events))
    {
        let keys = crate::panels::layer_keys(&c.core.meta().tech_routing, &c.core.meta().tech_cut);
        crate::panels::toggle_key(&mut c.tech_on, &keys, key);
    }

    // Tiles.
    let now = ctx.input(|i| i.time);
    c.core.poll(now);
    let shown = shown_groups(&c.tech_on, &c.core.meta().groups);
    c.core.set_groups(&shown);
    let plan = c.core.plan(&c.cam, view_px, ppp, now);
    let work = c.core.take_gpu_work();
    let st = style_for(&ctx);
    let role = |r: ObjectRole| st.object(r).stroke.color;
    ui.painter().rect_filled(rect, 0.0, st.background);
    ui.painter().add(egui::Shape::Callback(
        egui_wgpu::Callback::new_paint_callback(
            rect,
            TileCallback {
                world,
                work,
                draws: plan.draws.clone(),
                scale: (c.cam.scale * ppp) as f32,
                view: size_px,
                center: c.cam.center,
                origin_px,
                vis: c.visibility(),
                placement: placement_styles(&st),
                tech: {
                    let mut tech = st.technologies.clone();
                    crate::view_style::with_dense_dots(&mut tech, &c.dense_dots);
                    tech
                },
                unknown: st.unknown,
                routing: c.core.meta().tech_routing.clone(),
                sizes: c.core.meta().sizes.clone(),
            },
        ),
    ));

    let painter = ui.painter_at(rect);
    // The die.
    let die = c.die();
    let corners: Vec<[f64; 2]> = [
        [die[0], die[1]],
        [die[2], die[1]],
        [die[2], die[3]],
        [die[0], die[3]],
    ]
    .iter()
    .map(|p| screen_point(rect, &c.cam, *p))
    .collect();
    for i in 0..4 {
        if let Some(seg) = clip_segment(corners[i], corners[(i + 1) % 4], rect) {
            painter.line_segment(seg, Stroke::new(1.0, role(ObjectRole::Die)));
        }
    }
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
    if c.labels && labels_active(plan.z, world.zmax, plan.sharp) {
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
const LABEL_MAX: f32 = 16.0;
const LABEL_MIN: f32 = 7.0;
/// The steps in which the font grows from the smallest to the largest.
const LABEL_STEP: f32 = 0.5;
/// The fewest characters of a name that an elided label keeps.
const LABEL_MIN_TAIL: usize = 4;
/// The width of a monospace character over its font size.
const LABEL_ASPECT: f32 = 0.6;
/// The distance of two lines of a label over its font size.
const LABEL_LINE: f32 = 1.1;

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
            format!("{seg}/")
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
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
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
        // start is what goes. The ellipsis takes one place; fewer than four characters are noise.
        let leaf = segs[segs.len() - 1];
        if cols < 1 + LABEL_MIN_TAIL {
            return None;
        }
        let n = leaf.chars().count();
        let tail: String = leaf.chars().skip(n - (cols - 1)).collect();
        return Some((vec![format!("…{tail}")], LABEL_MIN));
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
/// whole; only a leaf wider than the cell is cut to `…` and its end. A tall thin cell shows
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
/// their object, each kept if its text box, with a small padding, overlaps none kept before it,
/// at most `limit` of them. The result does not depend on the order of the input.
fn place_labels(mut cands: Vec<Candidate>, limit: usize) -> Vec<Candidate> {
    cands.sort_by(|a, b| {
        b.area
            .cmp(&a.area)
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
        let free = (x0..=x1).all(|x| {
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
fn labels(c: &mut Connected, painter: &egui::Painter, rect: Rect, plan: &Plan) {
    let zmax = c.core.world().zmax;
    let mut cands = Vec::new();
    for d in &plan.draws {
        if d.group != sc_tiles::PLACEMENT || d.source.z != zmax || d.source != d.area {
            continue;
        }
        let Some(l) = c.core.loaded(d.group, d.source) else {
            continue;
        };
        let Some(insts) = l.tile.vectors.iter().find(|v| v.0 == Layer::INSTANCES) else {
            continue;
        };
        for (obj, text) in &l.tile.labels {
            let Ok(i) = insts.1.binary_search_by_key(obj, |f| f.object) else {
                continue;
            };
            let r = insts.1[i].rect;
            let Some((cell, fit)) = label_cell(rect, &c.cam, r, text) else {
                continue;
            };
            cands.push(Candidate {
                object: *obj,
                area: i64::from(r[2] - r[0]) * i64::from(r[3] - r[1]),
                cell,
                fit,
            });
        }
    }
    for cand in place_labels(cands, LABEL_LIMIT) {
        paint_label(
            &painter.with_clip_rect(cand.cell.intersect(painter.clip_rect())),
            &cand,
        );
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

#[allow(
    clippy::many_single_char_names,
    reason = "c is the connection, p the pointer, w the world point"
)]
fn do_pick(c: &mut Connected, rect: Rect, p: Pos2, ppp: f64, plan: &Plan) {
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
        if let Some(f) = pick(&l.tile, w, tol, &|k| vis.shows(d.group, k)) {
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
            Some(1)
        );
        assert_eq!(
            digit_in(&[key(Key::Num0, true, false, Modifiers::NONE)]),
            Some(10)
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
}
