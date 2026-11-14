//! The one text field of the workstation: a frame on the input colour (the accent border while it
//! has the focus), an optional icon at its left, the text in the data font and a placeholder, and a
//! clear button when asked for. Every text field of the app is this one (a test reads the sources):
//! a view chooses its width, its font size, its hint and whether the text is centred, and never
//! restyles it.
//!
//! Vertical centring. The text edit lays its line out in a box as high as the line of its font; the
//! ink of the text sits in that box where the font puts it, not at its middle. The field places the
//! box so that the middle of the lower-case letters (from the x-height to the baseline, measured on
//! the laid out letter `x`) is on the centre line of the field, rounded to a physical pixel, and
//! the text edit is exactly as high as the box (no least height of a widget, no margin). The
//! placeholder is laid out in the same font and drawn at the same place, and the cursor spans the
//! same box, so text, placeholder and cursor share the centre line at any density.

use egui::{CornerRadius, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2};

use super::{mono, tokens};

/// The height of a field, in points.
pub const HEIGHT: f32 = 22.0;
/// The height of a small field (a number in a bar), in points.
pub const SMALL_HEIGHT: f32 = 20.0;
/// The space between the frame and the text, in points.
const PAD: f32 = 6.0;
/// The width the icon takes with its space, in points.
const ICON_W: f32 = 19.0;
/// The width the clear button takes, in points.
const CLEAR_W: f32 = 19.0;

/// What a field shows.
#[derive(Clone, Copy, Debug)]
pub struct Field<'a> {
    /// The width, in points.
    pub width: f32,
    /// The height, in points: [`HEIGHT`] or [`SMALL_HEIGHT`].
    pub height: f32,
    /// The size of the data font, in points.
    pub size: f32,
    /// The placeholder while the text is empty.
    pub hint: &'a str,
    /// The icon at the left (`funnel` for a filter), if any.
    pub icon: Option<&'static str>,
    /// A clear button at the right while the text is not empty.
    pub clear: bool,
    /// The text is centred (a number); else it starts at the left.
    pub centred: bool,
}

impl Default for Field<'_> {
    fn default() -> Self {
        Self {
            width: 150.0,
            height: HEIGHT,
            size: 12.0,
            hint: "",
            icon: None,
            clear: false,
            centred: false,
        }
    }
}

/// What a field did in this frame.
pub struct FieldOut {
    /// The response of the text edit: change, focus, lost focus.
    pub edit: Response,
    /// The clear button was clicked (the text is cleared already).
    pub cleared: bool,
    /// The rectangle of the field.
    pub rect: Rect,
}

/// The top of the line box of `font` that puts the middle of its lower-case letters on
/// `centre_y`, on a whole physical pixel; and the height of the box.
#[must_use]
pub fn line_top(ui: &Ui, font: &egui::FontId, centre_y: f32) -> (f32, f32) {
    let probe = ui
        .painter()
        .layout_no_wrap("x".to_owned(), font.clone(), tokens(ui.ctx()).text);
    let ink = probe.mesh_bounds;
    let mid = if ink.is_finite() {
        f32::midpoint(ink.top(), ink.bottom())
    } else {
        probe.size().y / 2.0
    };
    let ppp = ui.ctx().pixels_per_point();
    let top = ((centre_y - mid) * ppp).round() / ppp;
    (top, probe.size().y)
}

/// Shows the field `f` for `text` under the id `id`.
pub fn text_field(ui: &mut Ui, id: egui::Id, text: &mut String, f: &Field<'_>) -> FieldOut {
    let t = tokens(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(f.width, f.height), Sense::hover());
    let focused = ui.memory(|m| m.has_focus(id));
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        t.input,
        Stroke::new(1.0, if focused { t.accent } else { t.input_border }),
        StrokeKind::Inside,
    );
    let mut left = rect.left() + PAD;
    if let Some(icon) = f.icon {
        sc_craft_adapter::icons::paint(
            ui,
            icon,
            Rect::from_center_size(Pos2::new(left + 6.0, rect.center().y), Vec2::splat(12.0)),
            t.text_dim,
        );
        left += ICON_W;
    }
    let show_clear = f.clear && !text.is_empty();
    let right = rect.right() - if show_clear { CLEAR_W + 2.0 } else { PAD };
    let font = mono(f.size);
    let (top, line_h) = line_top(ui, &font, rect.center().y);
    let edit_rect = Rect::from_min_max(
        Pos2::new(left, top),
        Pos2::new(right.max(left + 1.0), top + line_h),
    );
    let align = if f.centred {
        egui::Align2::CENTER_CENTER
    } else {
        egui::Align2::LEFT_CENTER
    };
    // The text sits in a child of exactly its line box, clipped to the field. The child is not
    // allocated in the parent, so the text, its length or the focus moves nothing after the field.
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(edit_rect));
    inner.set_clip_rect(inner.clip_rect().intersect(rect.shrink(1.0)));
    // The text edit is as high as its line: a least height would centre the line in a taller box.
    inner.spacing_mut().interact_size.y = 0.0;
    // The cursor of the text edit spans its line box, whose middle is not the middle of the ink:
    // the field draws the cursor itself, on the centre line.
    inner.visuals_mut().text_cursor.stroke.color = egui::Color32::TRANSPARENT;
    let out = egui::TextEdit::singleline(text)
        .id(id)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
        .font(font.clone())
        .clip_text(true)
        .align(align)
        .desired_width(edit_rect.width())
        .min_size(edit_rect.size())
        .show(&mut inner);
    if out.response.has_focus()
        && let Some(c) = out.cursor_range
    {
        let at = out.galley.pos_from_cursor(c.primary);
        let x = ((out.galley_pos.x + at.min.x) * ui.ctx().pixels_per_point()).round()
            / ui.ctx().pixels_per_point();
        let half = (line_h * 0.4).round();
        ui.painter().with_clip_rect(rect.shrink(1.0)).vline(
            x,
            rect.center().y - half..=rect.center().y + half,
            Stroke::new(1.5, t.text),
        );
    }
    let edit = out.response.response;
    if text.is_empty() && !f.hint.is_empty() {
        let g = ui
            .painter()
            .layout_no_wrap(f.hint.to_owned(), font, t.text_disabled);
        let x = if f.centred {
            edit_rect.center().x - g.size().x / 2.0
        } else {
            edit_rect.left()
        };
        ui.painter()
            .with_clip_rect(rect.shrink(1.0))
            .galley(Pos2::new(x, top), g, t.text_disabled);
    }
    let mut cleared = false;
    if show_clear {
        let c = Rect::from_center_size(
            Pos2::new(rect.right() - 3.0 - 8.0, rect.center().y),
            Vec2::splat(16.0),
        );
        let r = ui.interact(c, id.with("clear"), Sense::click());
        if r.hovered() {
            ui.painter().rect_filled(c, CornerRadius::same(3), t.hover);
        }
        sc_craft_adapter::icons::paint(
            ui,
            "x",
            Rect::from_center_size(c.center(), Vec2::splat(12.0)),
            if r.hovered() { t.text } else { t.text_dim },
        );
        if r.on_hover_text("Clear").clicked() {
            text.clear();
            cleared = true;
        }
    }
    FieldOut {
        edit,
        cleared,
        rect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shapes of `x`, nested lists flattened.
    fn flat(x: &egui::Shape, out: &mut Vec<egui::Shape>) {
        match x {
            egui::Shape::Vec(v) => v.iter().for_each(|y| flat(y, out)),
            o => out.push(o.clone()),
        }
    }

    /// The middle of the capitals of the typed text, of the placeholder and of the cursor, and the
    /// centre of the field.
    fn centres(density: f32, text: &str, focus: bool, f: &Field<'_>) -> (f32, f32, f32, f32) {
        let ctx = egui::Context::default();
        sc_craft_adapter::theme::install_fonts(&ctx);
        sc_craft_adapter::icons::install(&ctx);
        ctx.set_pixels_per_point(density);
        let id = egui::Id::unique("field-under-test");
        let mut s = text.to_owned();
        let mut field = Rect::NOTHING;
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.add_space(17.3);
                    if focus {
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    field = text_field(ui, id, &mut s, f).rect;
                },
            );
            shapes.clear();
            for c in &out.shapes {
                flat(&c.shape, &mut shapes);
            }
            out.textures_delta.clear();
        }
        // The middle of the ink of the first `x` of a text shape.
        let cap_mid = |t: &egui::epaint::TextShape| {
            let row = &t.galley.rows[0];
            let g = row.glyphs.iter().find(|g| g.chr == 'x');
            let g = g.expect("an x in the text");
            let top = t.pos.y + row.pos.y + g.pos.y + g.uv_rect.offset.y;
            top + g.uv_rect.size.y / 2.0
        };
        let mut typed = f32::NAN;
        let mut hint = f32::NAN;
        let mut cursor = f32::NAN;
        for s in &shapes {
            match s {
                egui::Shape::Text(t) if t.galley.job.text == text && !text.is_empty() => {
                    typed = cap_mid(t);
                }
                egui::Shape::Text(t) if t.galley.job.text == f.hint => hint = cap_mid(t),
                // The cursor: a visible vertical line or bar of the height of a line.
                egui::Shape::LineSegment { points, stroke }
                    if (points[0].x - points[1].x).abs() < 0.01 && stroke.color.a() > 0 =>
                {
                    cursor = f32::midpoint(points[0].y, points[1].y);
                }
                egui::Shape::Rect(r)
                    if r.rect.width() <= 2.5 && r.rect.height() > 8.0 && r.fill.a() > 0 =>
                {
                    cursor = r.rect.center().y;
                }
                _ => {}
            }
        }
        (typed, hint, cursor, field.center().y)
    }

    #[test]
    fn text_placeholder_and_cursor_sit_on_the_centre_line_at_density_1_and_2() {
        for f in [
            Field {
                hint: "Find index",
                icon: Some("funnel"),
                clear: true,
                ..Field::default()
            },
            Field {
                width: 34.0,
                height: SMALL_HEIGHT,
                size: 11.0,
                hint: "x",
                centred: true,
                ..Field::default()
            },
        ] {
            for density in [1.0_f32, 2.0] {
                let (_, hint, _, centre) = centres(density, "", false, &f);
                assert!(
                    (hint - centre).abs() <= 0.5,
                    "the placeholder at {hint} and the field centre {centre} at density {density}"
                );
                let (typed, _, cursor, centre) = centres(density, "Ex_stage_x", true, &f);
                assert!(
                    (typed - centre).abs() <= 0.5,
                    "the text at {typed} and the field centre {centre} at density {density}"
                );
                assert!(
                    (cursor - centre).abs() <= 0.5,
                    "the cursor at {cursor} and the field centre {centre} at density {density}"
                );
            }
        }
    }

    /// Every text field of the crate is the kit field: a text edit is made here and nowhere else.
    #[test]
    fn no_text_edit_outside_the_kit_field() {
        fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).expect("the sources").flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("kit/field.rs") {
                    let src = std::fs::read_to_string(&p).expect("a source");
                    for (n, line) in src.lines().enumerate() {
                        let code = line.split("//").next().unwrap_or("");
                        if code.contains("TextEdit") {
                            out.push(format!("{}:{}: {}", p.display(), n + 1, line.trim()));
                        }
                    }
                }
            }
        }
        let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("the crate folder");
        let mut found = Vec::new();
        walk(&std::path::Path::new(&manifest).join("src"), &mut found);
        assert!(
            found.is_empty(),
            "text fields outside kit::field (use kit::field::text_field): {found:#?}"
        );
    }
}
