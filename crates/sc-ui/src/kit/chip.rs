//! The state chip (one component for the panel header and the status bar) and the panel header.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "screen points, small counts and seconds between f32 and f64 are far below the precision limits"
)]

use egui::{Align2, Color32, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, epaint};

use super::analysis::{AnalysisState, ChipKind, ChipView};
use super::{motion, tokens};

/// The height of a chip.
pub const CHIP_HEIGHT: f32 = 18.0;
/// The length of the bar of a chip.
const BAR_WIDTH: f32 = 34.0;
/// The height of the panel header.
pub const HEADER_HEIGHT: f32 = 32.0;

fn font() -> FontId {
    FontId::proportional(11.5)
}

/// The points of an arc of `sweep` radians from `start` on a circle.
#[must_use]
pub fn arc_points(center: Pos2, radius: f32, start: f32, sweep: f32, steps: usize) -> Vec<Pos2> {
    (0..=steps)
        .map(|i| {
            let a = start + sweep * i as f32 / steps.max(1) as f32;
            center + radius * Vec2::new(a.cos(), a.sin())
        })
        .collect()
}

fn paint_lead(ui: &Ui, kind: ChipKind, c: Pos2, dim: Color32, text: Color32, bad: Color32) {
    let p = ui.painter();
    match kind {
        ChipKind::NotRun => {
            p.circle_stroke(c, 3.5, Stroke::new(1.5, dim));
        }
        ChipKind::Run | ChipKind::Indeterminate | ChipKind::Stale => {
            // 270 degrees of a ring; it turns, or stands still with reduced motion.
            let start = motion::spinner_angle(ui.ctx()).unwrap_or(0.0);
            p.add(Shape::line(
                arc_points(c, 4.0, start, std::f32::consts::TAU * 0.75, 18),
                Stroke::new(1.5, text),
            ));
        }
        ChipKind::Ready => {
            p.circle_filled(c, 3.0, dim);
        }
        ChipKind::StaleOff => {
            for i in 0..6 {
                let a = std::f32::consts::TAU * i as f32 / 6.0;
                p.add(Shape::line(
                    arc_points(c, 4.0, a, std::f32::consts::TAU / 12.0, 3),
                    Stroke::new(1.5, dim),
                ));
            }
        }
        ChipKind::Failed => {
            let r = 5.5;
            p.add(Shape::closed_line(
                vec![
                    c + Vec2::new(0.0, -r),
                    c + Vec2::new(r, r * 0.8),
                    c + Vec2::new(-r, r * 0.8),
                ],
                Stroke::new(1.2, bad),
            ));
            p.text(
                c + Vec2::new(0.0, 1.0),
                Align2::CENTER_CENTER,
                "!",
                FontId::proportional(7.5),
                bad,
            );
        }
        ChipKind::Na => {}
    }
}

fn lead_width(kind: ChipKind) -> f32 {
    if kind == ChipKind::Na { 0.0 } else { 10.0 }
}

/// Draws a chip: lead glyph, name, text and a bar. `hover` is the text of the tooltip. The
/// response senses clicks (a click on a status bar chip opens its panel).
pub fn chip(ui: &mut Ui, name: Option<&str>, view: &ChipView, hover: Option<&str>) -> Response {
    let tok = tokens(ui.ctx());
    let bad = crate::view_style::alert_color(ui.ctx());
    let ink = |colour: Color32| colour;
    let name_galley = name.map(|label| {
        ui.painter()
            .layout_no_wrap(label.to_owned(), font(), ink(tok.text_dim))
    });
    let text_color = if view.kind == ChipKind::NotRun || view.kind == ChipKind::Na {
        tok.text_dim
    } else {
        tok.text
    };
    let text_galley = ui
        .painter()
        .layout_no_wrap(view.text.clone(), font(), text_color);
    let has_bar = view.fraction.is_some() || view.kind == ChipKind::Indeterminate;
    let lead = lead_width(view.kind);
    let mut width = 14.0 + text_galley.size().x;
    let gap = 6.0;
    if lead > 0.0 {
        width += lead + gap;
    }
    if let Some(galley) = &name_galley {
        width += galley.size().x + gap;
    }
    if has_bar {
        width += BAR_WIDTH + gap;
    }
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(width, CHIP_HEIGHT), Sense::click());
    if let Some(tip) = hover {
        resp = resp.on_hover_text(tip);
    }
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let failed = view.kind == ChipKind::Failed;
    let failed_mix = motion::fade(ui.ctx(), resp.id.with("failed"), failed);
    let outline = tok
        .divider
        .lerp_to_gamma(bad.gamma_multiply(0.45), failed_mix);
    let paint = ui.painter();
    paint.rect_filled(rect, CHIP_HEIGHT / 2.0, tok.panel);
    if matches!(view.kind, ChipKind::Stale | ChipKind::StaleOff) {
        let inner = rect.shrink(0.5);
        let pts = vec![
            inner.left_top(),
            inner.right_top(),
            inner.right_bottom(),
            inner.left_bottom(),
            inner.left_top(),
        ];
        paint.extend(Shape::dashed_line(
            &pts,
            Stroke::new(1.0, outline),
            3.0,
            2.0,
        ));
    } else {
        paint.rect_stroke(
            rect,
            CHIP_HEIGHT / 2.0,
            Stroke::new(1.0, outline),
            epaint::StrokeKind::Inside,
        );
    }
    let mut x = rect.left() + 7.0;
    let cy = rect.center().y;
    if lead > 0.0 {
        paint_lead(
            ui,
            view.kind,
            Pos2::new(x + lead / 2.0 - 1.0, cy),
            tok.text_dim,
            tok.text,
            bad,
        );
        x += lead + gap;
    }
    let paint = ui.painter();
    if let Some(galley) = name_galley {
        let advance = galley.size().x;
        let color = if failed { bad } else { tok.text_dim };
        paint.galley(Pos2::new(x, cy - galley.size().y / 2.0), galley, color);
        x += advance + gap;
    }
    let advance = text_galley.size().x;
    paint.galley(
        Pos2::new(x, cy - text_galley.size().y / 2.0),
        text_galley,
        text_color,
    );
    x += advance + gap;
    if has_bar {
        let track = Rect::from_min_size(Pos2::new(x, cy - 1.5), Vec2::new(BAR_WIDTH, 3.0));
        paint_bar(ui, track, view, resp.id, &tok);
    }
    resp
}

/// The bar of a chip or a header: the fraction, or the moving segment.
fn paint_bar(
    ui: &Ui,
    track: Rect,
    view: &ChipView,
    id: egui::Id,
    t: &sc_craft_adapter::theme::Tokens,
) {
    let p = ui.painter();
    p.rect_filled(track, 1.5, t.divider);
    let (a, b) = match view.fraction {
        Some(f) => (0.0, motion::follow(ui.ctx(), id.with("bar"), f)),
        None => motion::indeterminate_now(ui.ctx()),
    };
    let (a, b) = (a.clamp(0.0, 1.0), b.clamp(0.0, 1.0));
    if b > a {
        let fill = Rect::from_min_max(
            Pos2::new(track.left() + track.width() * a, track.top()),
            Pos2::new(track.left() + track.width() * b, track.bottom()),
        );
        p.rect_filled(fill, 1.5, t.text);
    }
}

/// What the header reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeaderOut {
    /// The cancel button of a running analysis was clicked.
    pub cancel: bool,
}

/// The panel header: title, state chip, info lines and actions on the right. `info` is extra
/// text after the chip (the first line is the main one); the state adds its own lines. A
/// cancellable running state shows the cancel button before `actions`.
pub fn panel_header(
    ui: &mut Ui,
    title: &str,
    state: Option<&AnalysisState>,
    info: &[String],
    actions: impl FnOnce(&mut Ui),
) -> HeaderOut {
    let t = tokens(ui.ctx());
    let mut out = HeaderOut::default();
    egui::Frame::NONE
        .fill(t.panel_darker)
        .inner_margin(egui::Margin::symmetric(10, 0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            egui::Sides::new()
                .height(HEADER_HEIGHT)
                .spacing(6.0)
                .shrink_left()
                .truncate()
                .show(
                    ui,
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(
                            egui::RichText::new(title)
                                .color(t.text_strong)
                                .font(FontId::proportional(12.5)),
                        );
                        if let Some(state) = state {
                            let view = state.chip();
                            chip(ui, None, &view, state.hover().as_deref());
                        }
                        let lines: Vec<String> = info
                            .iter()
                            .cloned()
                            .chain(state.map(AnalysisState::info).unwrap_or_default())
                            .collect();
                        for (i, line) in lines.iter().enumerate() {
                            let color = if i == 0 { t.text } else { t.text_dim };
                            ui.add(
                                egui::Label::new(egui::RichText::new(line).color(color).size(12.0))
                                    .truncate(),
                            );
                        }
                    },
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        // Right to left: the last action is added first.
                        actions(ui);
                        if state.is_some_and(AnalysisState::cancellable)
                            && ui.small_button("Cancel").clicked()
                        {
                            out.cancel = true;
                        }
                    },
                );
        });
    let y = ui.cursor().top();
    let x = ui.max_rect().x_range();
    ui.painter().hline(x, y, Stroke::new(1.0, t.divider));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arcs_stay_on_the_circle_and_sweep_the_requested_angle() {
        let c = Pos2::new(10.0, 20.0);
        let pts = arc_points(c, 4.0, 0.0, std::f32::consts::PI, 8);
        assert_eq!(pts.len(), 9);
        for p in &pts {
            assert!(((*p - c).length() - 4.0).abs() < 1e-4);
        }
        assert!((pts[0].x - 14.0).abs() < 1e-4 && (pts[8].x - 6.0).abs() < 1e-4);
    }

    #[test]
    fn a_chip_is_as_wide_as_its_parts() {
        let ctx = egui::Context::default();
        let mut widths = Vec::new();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for kind in [ChipKind::NotRun, ChipKind::Run, ChipKind::Na] {
                let bar = (kind == ChipKind::Run).then_some(0.5);
                let view = ChipView {
                    kind,
                    text: "x".into(),
                    fraction: bar,
                };
                widths.push(chip(ui, Some("Timing"), &view, None).rect.width());
            }
        });
        out.drop_without_applying_deltas();
        // The same text: a bar adds its length and a gap, no lead glyph takes its width away.
        assert!(
            (widths[1] - widths[0] - (BAR_WIDTH + 6.0)).abs() < 0.01,
            "{widths:?}"
        );
        assert!((widths[0] - widths[2] - 16.0).abs() < 0.01, "{widths:?}");
    }
}
