//! Controls: switch, segmented control, swatch, legend chip and tooltip.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "screen points, small counts and seconds between f32 and f64 are far below the precision limits"
)]

use egui::{
    Color32, CornerRadius, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui,
    Vec2,
};
use sc_render::GeometryStyle;

use super::{mono, motion, on_accent, tokens};

/// A switch for a group or an option (a checkbox is for the visibility of one layer). The knob
/// and the colours follow the value in the UI duration with the ease-out.
pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    let t = tokens(ui.ctx());
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(24.0, 14.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let f = motion::fade(ui.ctx(), resp.id, *on);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect(
            rect,
            CornerRadius::same(7),
            t.button.lerp_to_gamma(t.accent, f),
            Stroke::new(1.0, t.button_border.lerp_to_gamma(t.accent, f)),
            StrokeKind::Inside,
        );
        let x = rect.left() + 6.0 + f * 11.0;
        p.circle_filled(
            Pos2::new(x, rect.center().y),
            5.0,
            t.text_dim.lerp_to_gamma(on_accent(&t), f),
        );
    }
    resp
}

/// A segmented control: one of `items` is selected. Returns the response of the whole control,
/// marked changed when the selection moved.
pub fn segmented(ui: &mut Ui, items: &[&str], selected: &mut usize) -> Response {
    let tok = tokens(ui.ctx());
    let font = egui::FontId::proportional(12.0);
    let galleys: Vec<_> = items
        .iter()
        .map(|item| {
            ui.painter()
                .layout_no_wrap((*item).to_owned(), font.clone(), tok.text_dim)
        })
        .collect();
    let widths: Vec<f32> = galleys
        .iter()
        .map(|galley| galley.size().x + 18.0)
        .collect();
    let total: f32 = widths.iter().sum();
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(total.max(1.0), 20.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        tok.input,
        Stroke::new(1.0, tok.input_border),
        StrokeKind::Inside,
    );
    let mut x = rect.left();
    for (i, (galley, width)) in galleys.into_iter().zip(&widths).enumerate() {
        let cell = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(*width, rect.height()));
        let click = ui.interact(cell, resp.id.with(i), Sense::click());
        if click.clicked() && *selected != i {
            *selected = i;
            resp.mark_changed();
        }
        let on_mix = motion::fade(ui.ctx(), resp.id.with(("on", i)), *selected == i);
        let hover = motion::fade(ui.ctx(), resp.id.with(("hover", i)), click.hovered());
        let back = Color32::TRANSPARENT
            .lerp_to_gamma(tok.hover, hover)
            .lerp_to_gamma(tok.accent, on_mix);
        let paint = ui.painter();
        paint.rect_filled(cell.shrink(1.0), CornerRadius::same(4), back);
        let color = tok
            .text_dim
            .lerp_to_gamma(tok.text, hover)
            .lerp_to_gamma(on_accent(&tok), on_mix);
        // The colour of the state wins over the one the text was laid out with.
        paint.galley_with_override_text_color(
            Pos2::new(x + 9.0, cell.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        if i > 0 {
            paint.vline(
                x,
                rect.y_range().shrink(1.0),
                Stroke::new(1.0, tok.input_border),
            );
        }
        x += width;
    }
    resp
}

/// What a swatch shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Swatch {
    /// Solid: a layer, a pin.
    Fill(Color32),
    /// Outline: an instance, a boundary.
    Outline(Color32),
    /// Outline with a cross: a via layer.
    Cut(Color32),
    /// A box with a cross and a faint fill: a rule marker.
    Mark(Color32),
    /// A line: a fly-line.
    Line(Color32),
    /// A dashed line: a bounding box.
    Dash(Color32),
    /// A diamond: a driver pin.
    Diamond(Color32),
    /// A gradient: a continuous scale.
    Ramp(Color32, Color32),
    /// A gradient over three stops: the arrival scale.
    Scale([Color32; 3]),
    /// The real look of a layer: its fill, pattern and outline as the canvas draws them.
    Pattern(GeometryStyle),
}

impl Swatch {
    /// The size of the swatch in points.
    #[must_use]
    pub fn size(&self) -> Vec2 {
        match self {
            Self::Line(_) | Self::Dash(_) => Vec2::new(14.0, 10.0),
            Self::Ramp(..) | Self::Scale(_) => Vec2::new(24.0, 8.0),
            Self::Pattern(_) => Vec2::splat(12.0),
            _ => Vec2::splat(10.0),
        }
    }
}

/// The three points of a disclosure triangle in a box centred on `c`: pointing down when open,
/// right when closed.
#[must_use]
pub fn disclosure_points(c: Pos2, open: bool) -> [Pos2; 3] {
    if open {
        [
            c + Vec2::new(-3.5, -2.0),
            c + Vec2::new(3.5, -2.0),
            c + Vec2::new(0.0, 3.0),
        ]
    } else {
        [
            c + Vec2::new(-2.0, -3.5),
            c + Vec2::new(-2.0, 3.5),
            c + Vec2::new(3.0, 0.0),
        ]
    }
}

/// A disclosure triangle for a section header or a folded row.
pub fn disclosure(ui: &mut Ui, open: bool) {
    let t = tokens(ui.ctx());
    let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().add(egui::Shape::convex_polygon(
        disclosure_points(r.center(), open).to_vec(),
        t.text_dim,
        Stroke::NONE,
    ));
}

/// The side of an icon button and of its icon.
pub const ICON_BUTTON: f32 = 22.0;
pub const ICON_SIZE: f32 = 14.0;

/// A ghost button with an icon of the adapter's set (a toolbar of a panel). `selected` is a
/// switch that is on; a disabled button shows dimmed and does not click. The name is the
/// tooltip.
pub fn icon_button(ui: &mut Ui, icon: &str, name: &str, selected: bool, enabled: bool) -> Response {
    let t = tokens(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::splat(ICON_BUTTON),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let fill = if selected {
        t.tool_active
    } else if enabled && resp.hovered() {
        t.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(5), fill);
    let tint = if !enabled {
        t.text_disabled
    } else if selected {
        t.text_strong
    } else {
        t.icon
    };
    sc_craft_adapter::icons::paint(
        ui,
        icon,
        Rect::from_center_size(rect.center(), Vec2::splat(ICON_SIZE)),
        tint,
    );
    resp.on_hover_text(name)
}

/// A ghost button with an icon of the adapter's set and a label (the Fit and Rerun of a panel
/// header). A disabled button shows dimmed and does not click.
pub fn ghost_button(ui: &mut Ui, icon: &str, label: &str, enabled: bool) -> Response {
    plain_button(ui, Some(icon), label, enabled, false)
}

/// A ghost button with a label only (Previous of a pager).
pub fn ghost_text_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    plain_button(ui, None, label, enabled, false)
}

/// The default button of the kit: filled with the button colour and bordered, with an optional
/// icon of the adapter's set before its label (Run DRC, Zoom to marker). A disabled button shows
/// dimmed and does not click.
pub fn button(ui: &mut Ui, icon: Option<&str>, label: &str, enabled: bool) -> Response {
    plain_button(ui, icon, label, enabled, true)
}

/// A button: ghost (no fill, a hover tint) or bordered (the button fill and border), with an
/// optional icon before the label.
fn plain_button(
    ui: &mut Ui,
    icon: Option<&str>,
    label: &str,
    enabled: bool,
    bordered: bool,
) -> Response {
    let t = tokens(ui.ctx());
    let font = egui::FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, t.text);
    let lead = if icon.is_some() { ICON_SIZE + 5.0 } else { 0.0 };
    let size = Vec2::new(7.0 + lead + galley.size().x + 8.0, ICON_BUTTON);
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && resp.hovered();
    if bordered {
        ui.painter().rect(
            rect.shrink(0.5),
            CornerRadius::same(5),
            if hovered { t.hover } else { t.button },
            egui::Stroke::new(1.0, t.button_border),
            egui::StrokeKind::Inside,
        );
    } else if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(5), t.hover);
    }
    if let Some(name) = icon {
        sc_craft_adapter::icons::paint(
            ui,
            name,
            Rect::from_center_size(
                Pos2::new(rect.left() + 7.0 + ICON_SIZE / 2.0, rect.center().y),
                Vec2::splat(ICON_SIZE),
            ),
            if enabled { t.icon } else { t.text_disabled },
        );
    }
    ui.painter().galley(
        Pos2::new(
            rect.left() + 7.0 + lead,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        if enabled { t.text } else { t.text_disabled },
    );
    resp
}

/// A row of the Layers panel: a switch, a swatch, a label and an optional count at the right.
pub fn swatch_row(ui: &mut Ui, on: &mut bool, kind: &Swatch, label: &str, count: Option<&str>) {
    let t = tokens(ui.ctx());
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 24.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.checkbox(on, "");
            let _ = swatch(ui, kind);
            ui.label(label);
            if let Some(n) = count {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(n).font(mono(11.0)).color(t.text_dim));
                });
            }
        },
    );
}

/// A hairline across the width, below a toolbar or a header.
pub fn rule(ui: &mut Ui) {
    let t = tokens(ui.ctx());
    let y = ui.cursor().top();
    ui.painter()
        .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, t.divider));
}

/// The two diagonals of a box, corner to corner.
#[must_use]
pub fn cross_lines(r: Rect) -> [[Pos2; 2]; 2] {
    [
        [r.left_top(), r.right_bottom()],
        [r.right_top(), r.left_bottom()],
    ]
}

/// Draws a swatch.
#[allow(clippy::too_many_lines, reason = "one arm per kind of swatch")]
pub fn swatch(ui: &mut Ui, kind: &Swatch) -> Response {
    let (rect, resp) = ui.allocate_exact_size(kind.size(), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let paint = ui.painter();
    let stroke = |color: Color32, width: f32| Stroke::new(width, color);
    match *kind {
        Swatch::Fill(color) => {
            paint.rect_filled(rect, 0.0, color);
        }
        Swatch::Outline(color) => {
            paint.rect_stroke(
                rect.shrink(0.5),
                0.0,
                stroke(color, 1.0),
                StrokeKind::Inside,
            );
        }
        Swatch::Cut(color) => {
            paint.rect_stroke(
                rect.shrink(0.5),
                0.0,
                stroke(color, 1.0),
                StrokeKind::Inside,
            );
            for line in cross_lines(rect.shrink(0.5)) {
                paint.line_segment(line, stroke(color, 1.0));
            }
        }
        Swatch::Mark(color) => {
            paint.rect(
                rect.shrink(0.5),
                0.0,
                color.gamma_multiply(0.14),
                stroke(color, 1.3),
                StrokeKind::Inside,
            );
            for line in cross_lines(rect.shrink(0.5)) {
                paint.line_segment(line, stroke(color, 1.0));
            }
        }
        Swatch::Line(color) => {
            paint.line_segment(
                [rect.left_center(), rect.right_center()],
                stroke(color, 1.5),
            );
        }
        Swatch::Dash(color) => {
            paint.extend(Shape::dashed_line(
                &[rect.left_center(), rect.right_center()],
                stroke(color, 1.5),
                3.0,
                2.0,
            ));
        }
        Swatch::Diamond(color) => {
            let (mid, radius) = (rect.center(), 4.0);
            paint.add(Shape::convex_polygon(
                vec![
                    mid + Vec2::new(0.0, -radius),
                    mid + Vec2::new(radius, 0.0),
                    mid + Vec2::new(0.0, radius),
                    mid + Vec2::new(-radius, 0.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        Swatch::Ramp(from, to) => {
            let steps = 12;
            for i in 0..steps {
                let x0 = rect.left() + rect.width() * i as f32 / steps as f32;
                let x1 = rect.left() + rect.width() * (i + 1) as f32 / steps as f32;
                let color = from.lerp_to_gamma(to, (i as f32 + 0.5) / steps as f32);
                paint.rect_filled(
                    Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.bottom())),
                    0.0,
                    color,
                );
            }
        }
        Swatch::Scale(stops) => {
            let count = 16;
            for i in 0..count {
                let x0 = rect.left() + rect.width() * i as f32 / count as f32;
                let x1 = rect.left() + rect.width() * (i + 1) as f32 / count as f32;
                let color =
                    crate::view_style::arrival_color(&stops, (i as f32 + 0.5) / count as f32);
                paint.rect_filled(
                    Rect::from_min_max(Pos2::new(x0, rect.top()), Pos2::new(x1, rect.bottom())),
                    0.0,
                    color,
                );
            }
        }
        Swatch::Pattern(style) => {
            // The canvas draws from layer with this style; the swatch is the same call.
            paint.rect_filled(
                rect,
                0.0,
                paint.ctx().global_style().visuals.extreme_bg_color,
            );
            sc_render::paint_geometry(
                &paint.with_clip_rect(rect),
                &sc_render::Viewport::default(),
                rect,
                style,
            );
        }
    }
    resp
}

/// A legend chip: swatch, label and an optional value.
pub fn legend_chip(ui: &mut Ui, s: &Swatch, label: &str, value: Option<&str>) -> Response {
    let t = tokens(ui.ctx());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        swatch(ui, s);
        ui.label(RichText::new(label).size(12.0).color(t.text));
        if let Some(v) = value {
            ui.label(RichText::new(v).font(mono(11.0)).color(t.text_dim));
        }
    })
    .response
}

/// The tooltip of the kit: pairs of a dim name and a value in the data font. It shows without a
/// fade.
#[must_use]
pub fn tooltip(resp: Response, rows: &[(&str, &str)]) -> Response {
    resp.on_hover_ui(|ui| {
        let t = tokens(ui.ctx());
        for (k, v) in rows {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new(*k).size(11.5).color(t.text_dim));
                ui.label(RichText::new(*v).font(mono(11.0)).color(t.text));
            });
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_disclosure_triangle_points_down_open_and_right_closed() {
        let c = Pos2::new(10.0, 10.0);
        let open = disclosure_points(c, true);
        assert_eq!(open[0].y, open[1].y);
        assert!(open[2].y > open[0].y && (open[2].x - c.x).abs() < 1e-6);
        let shut = disclosure_points(c, false);
        assert_eq!(shut[0].x, shut[1].x);
        assert!(shut[2].x > shut[0].x && (shut[2].y - c.y).abs() < 1e-6);
    }

    use super::*;

    #[test]
    fn the_cross_joins_opposite_corners() {
        let r = Rect::from_min_max(Pos2::new(1.0, 2.0), Pos2::new(11.0, 12.0));
        let [a, b] = cross_lines(r);
        assert_eq!(a, [Pos2::new(1.0, 2.0), Pos2::new(11.0, 12.0)]);
        assert_eq!(b, [Pos2::new(11.0, 2.0), Pos2::new(1.0, 12.0)]);
    }

    #[test]
    fn swatch_sizes_follow_the_kinds() {
        let c = Color32::from_gray(9);
        assert_eq!(Swatch::Fill(c).size(), Vec2::splat(10.0));
        assert_eq!(Swatch::Line(c).size(), Vec2::new(14.0, 10.0));
        assert_eq!(Swatch::Dash(c).size(), Swatch::Line(c).size());
        assert!(Swatch::Ramp(c, c).size().x > 14.0);
        assert_eq!(
            Swatch::Pattern(GeometryStyle::outline(c)).size(),
            Vec2::splat(12.0)
        );
    }

    #[test]
    fn a_switch_flips_on_click_and_a_segment_selects() {
        let ctx = egui::Context::default();
        super::motion::set_reduced(&ctx, true);
        let mut on = false;
        let mut sel = 0_usize;
        let mut sw_rect = Rect::NOTHING;
        let mut seg_rect = Rect::NOTHING;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 100.0));
        let frame = |ctx: &egui::Context,
                     events: Vec<egui::Event>,
                     on: &mut bool,
                     sel: &mut usize,
                     sw: &mut Rect,
                     sg: &mut Rect| {
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    *sw = switch(ui, on).rect;
                    *sg = segmented(ui, &["Off", "Selection", "Small nets"], sel).rect;
                },
            );
            out.drop_without_applying_deltas();
        };
        frame(&ctx, vec![], &mut on, &mut sel, &mut sw_rect, &mut seg_rect);
        let click = |p: Pos2| {
            vec![
                egui::Event::PointerMoved(p),
                egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        frame(
            &ctx,
            click(sw_rect.center()),
            &mut on,
            &mut sel,
            &mut sw_rect,
            &mut seg_rect,
        );
        assert!(on, "the switch turned on");
        // Click inside the second segment (the first is about 40 wide).
        let target = Pos2::new(
            seg_rect.left() + seg_rect.width() * 0.5,
            seg_rect.center().y,
        );
        frame(
            &ctx,
            click(target),
            &mut on,
            &mut sel,
            &mut sw_rect,
            &mut seg_rect,
        );
        assert_eq!(sel, 1);
    }

    /// The text of the selected segment is painted in the on-accent colour, not in the colour
    /// the text was laid out with.
    #[test]
    fn the_selected_segment_reads_on_the_accent() {
        fn texts(shape: &egui::Shape, out: &mut Vec<(String, Option<Color32>)>) {
            match shape {
                egui::Shape::Text(t) => {
                    out.push((t.galley.text().to_owned(), t.override_text_color));
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        for dark in [true, false] {
            let ctx = egui::Context::default();
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            super::motion::set_reduced(&ctx, true);
            let mut sel = 0_usize;
            let mut found = Vec::new();
            for _ in 0..2 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 100.0))),
                        ..Default::default()
                    },
                    |ui| {
                        segmented(ui, &["Setup", "Hold"], &mut sel);
                    },
                );
                found.clear();
                for s in &out.shapes {
                    texts(&s.shape, &mut found);
                }
                out.textures_delta.clear();
            }
            let tok = tokens(&ctx);
            let setup = found.iter().find(|t| t.0 == "Setup").expect("Setup drawn");
            assert_eq!(
                setup.1,
                Some(on_accent(&tok)),
                "dark {dark}: the selected text colour"
            );
            let hold = found.iter().find(|t| t.0 == "Hold").expect("Hold drawn");
            assert_eq!(
                hold.1,
                Some(tok.text_dim),
                "dark {dark}: the other segment is dim"
            );
        }
    }
}
