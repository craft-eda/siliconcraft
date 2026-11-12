//! The status bar with its fixed slots, the same on every view: tool hint | zoom, tool, mode |
//! analysis chips | selection | coordinates.

#![allow(clippy::cast_precision_loss, reason = "the number of chips is tiny")]

use egui::{Align, Layout, Pos2, Rect, Response, RichText, Sense, Stroke, Ui, UiBuilder, Vec2};

use super::analysis::AnalysisState;
use super::{chip, mono, tokens};

/// The height of the bar.
pub const HEIGHT: f32 = 24.0;
/// The width of the tool hint slot.
pub const HINT_W: f32 = 250.0;
/// The width of the zoom, tool and mode slot.
pub const VIEW_W: f32 = 330.0;
/// The width of the coordinates slot.
pub const COORD_W: f32 = 210.0;
/// What the chips and the selection keep when the three fixed slots have to shrink.
const FLEX_MIN: f32 = 160.0;
/// The space between two chips.
const CHIP_GAP: f32 = 6.0;
/// The padding of a slot on each side.
const SLOT_PAD: f32 = 10.0;

/// The widths the chips get in `available` points: what each asks for (`natural`) when they all
/// fit with `gap` between them; when they do not, the small ones keep their width and the big ones
/// share what is left equally (water filling), so the cut falls on the longest texts.
#[must_use]
pub fn fit_widths(natural: &[f32], available: f32, gap: f32) -> Vec<f32> {
    let n = natural.len();
    if n == 0 {
        return Vec::new();
    }
    let budget = (available - gap * (n - 1) as f32).max(0.0);
    if natural.iter().sum::<f32>() <= budget {
        return natural.to_vec();
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|a, b| natural[*a].total_cmp(&natural[*b]));
    let mut out = vec![0.0; n];
    let mut left = budget;
    for (k, &i) in order.iter().enumerate() {
        let share = left / (n - k) as f32;
        out[i] = natural[i].min(share);
        left -= out[i];
    }
    out
}

/// The five slots of the bar, left to right; together they cover the bar exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slots {
    pub hint: Rect,
    pub view: Rect,
    pub chips: Rect,
    pub selection: Rect,
    pub coord: Rect,
}

/// Splits `bar` into the slots. The hint, view and coordinate slots have their fixed widths and
/// shrink together (keeping their proportions) only when the bar is too narrow to leave
/// `FLEX_MIN` to the rest. The selection takes the width of its text (`selection_w`) out of
/// what is left and the chips the room they ask for (`chips_w`); the hint takes all the free
/// width beyond its fixed width, so it is cut only when the window is too narrow.
#[must_use]
pub fn layout(bar: Rect, selection_w: f32, chips_w: f32) -> Slots {
    let width = bar.width().max(0.0);
    let fixed = HINT_W + VIEW_W + COORD_W;
    let k = ((width - FLEX_MIN).max(0.0) / fixed).min(1.0);
    let (hint_w, view_w, coord_w) = (HINT_W * k, VIEW_W * k, COORD_W * k);
    let rest = (width - hint_w - view_w - coord_w).max(0.0);
    let sel_w = if selection_w.is_finite() {
        selection_w.clamp(0.0, rest)
    } else {
        0.0
    };
    let chips_w = if chips_w.is_finite() {
        chips_w.clamp(0.0, rest - sel_w)
    } else {
        0.0
    };
    let hint_w = hint_w + (rest - sel_w - chips_w);
    let x0 = bar.left();
    let x1 = x0 + hint_w;
    let x2 = x1 + view_w;
    let x3 = x2 + chips_w;
    let x4 = x3 + sel_w;
    let slot =
        |a: f32, b: f32| Rect::from_min_max(Pos2::new(a, bar.top()), Pos2::new(b, bar.bottom()));
    Slots {
        hint: slot(x0, x1),
        view: slot(x1, x2),
        chips: slot(x2, x3),
        selection: slot(x3, x4),
        coord: slot(x4, bar.left() + width),
    }
}

/// An analysis chip of the status bar.
pub struct StatusChip<'a> {
    pub name: &'a str,
    pub state: &'a AnalysisState,
}

/// What the bar shows.
pub struct Content<'a> {
    pub hint: &'a str,
    pub zoom: &'a str,
    pub tool: &'a str,
    pub mode: &'a str,
    /// In the order Timing, CTS, DRC, only for the analyses the session has.
    pub chips: &'a [StatusChip<'a>],
    pub selection: &'a str,
    pub coordinates: &'a str,
}

/// What the bar reports.
pub struct Out {
    /// The zoom readout, for a menu.
    pub zoom: Response,
    /// The index of a chip that was clicked.
    pub chip_clicked: Option<usize>,
}

fn slot_ui(ui: &mut Ui, slot: Rect, layout: Layout) -> Ui {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(slot.shrink2(Vec2::new(SLOT_PAD, 0.0)))
            .layout(layout),
    );
    child.set_clip_rect(ui.clip_rect().intersect(slot));
    child
}

/// Draws the bar into the area the panel gives it.
#[allow(
    clippy::too_many_lines,
    reason = "one function for the five slots of the bar, left to right"
)]
pub fn show(ui: &mut Ui, content: &Content<'_>) -> Out {
    let tok = tokens(ui.ctx());
    let bar = ui.available_rect_before_wrap();
    let bar = Rect::from_min_size(bar.min, Vec2::new(bar.width(), HEIGHT));
    ui.painter().rect_filled(bar, 0.0, tok.app_bar);
    ui.painter()
        .hline(bar.x_range(), bar.top(), Stroke::new(1.0, tok.border));
    let sel_w = if content.selection.is_empty() {
        0.0
    } else {
        ui.painter()
            .layout_no_wrap(
                content.selection.to_owned(),
                egui::FontId::proportional(12.0),
                tok.text,
            )
            .size()
            .x
            + 20.0
    };
    // The chips ask for the width of their parts, so none is cut while there is room.
    let views: Vec<_> = content.chips.iter().map(|c| c.state.chip()).collect();
    let natural: Vec<f32> = content
        .chips
        .iter()
        .zip(&views)
        .map(|(c, v)| chip::width_of(ui, Some(c.name), v))
        .collect();
    let chips_w = if natural.is_empty() {
        0.0
    } else {
        natural.iter().sum::<f32>() + CHIP_GAP * (natural.len() - 1) as f32 + 2.0 * SLOT_PAD
    };
    let slots = layout(bar, sel_w, chips_w);
    let chip_widths = fit_widths(
        &natural,
        (slots.chips.width() - 2.0 * SLOT_PAD).max(0.0),
        CHIP_GAP,
    );
    for x in [slots.hint.right(), slots.view.right()] {
        ui.painter()
            .vline(x, bar.y_range().shrink(4.0), Stroke::new(1.0, tok.divider));
    }
    ui.painter().vline(
        slots.coord.left(),
        bar.y_range().shrink(4.0),
        Stroke::new(1.0, tok.divider),
    );

    let left = Layout::left_to_right(Align::Center);
    // Tool hint.
    let mut hint_ui = slot_ui(ui, slots.hint, left);
    hint_ui.spacing_mut().item_spacing.x = 6.0;
    let (icon, _) = hint_ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
    hint_ui
        .painter()
        .circle_stroke(icon.center(), 5.5, Stroke::new(1.0, tok.text_dim));
    hint_ui.painter().text(
        icon.center(),
        egui::Align2::CENTER_CENTER,
        "?",
        egui::FontId::proportional(8.5),
        tok.text_dim,
    );
    hint_ui
        .add(
            egui::Label::new(RichText::new(content.hint).size(12.0).color(tok.text_dim)).truncate(),
        )
        .on_hover_text(content.hint);
    // Zoom, tool, mode.
    let mut view_ui = slot_ui(ui, slots.view, left);
    view_ui.spacing_mut().item_spacing.x = 12.0;
    let zoom = view_ui
        .add(
            egui::Label::new(RichText::new(content.zoom).font(mono(11.0)).color(tok.text))
                .sense(Sense::click()),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    view_ui.add(
        egui::Label::new(RichText::new(content.tool).size(12.0).color(tok.text_dim)).truncate(),
    );
    view_ui.add(
        egui::Label::new(RichText::new(content.mode).size(12.0).color(tok.text_dim)).truncate(),
    );
    // Analysis chips.
    let mut chips_ui = slot_ui(ui, slots.chips, left);
    chips_ui.spacing_mut().item_spacing.x = CHIP_GAP;
    let mut chip_clicked = None;
    for (i, (sc, view)) in content.chips.iter().zip(&views).enumerate() {
        if chip::chip_in(
            &mut chips_ui,
            Some(sc.name),
            view,
            sc.state.hover().as_deref(),
            chip_widths[i],
        )
        .clicked()
        {
            chip_clicked = Some(i);
        }
    }
    // Selection.
    let mut sel_ui = slot_ui(ui, slots.selection, left);
    sel_ui.add(
        egui::Label::new(RichText::new(content.selection).size(12.0).color(tok.text)).truncate(),
    );
    // Coordinates, right aligned.
    let mut coord_ui = slot_ui(ui, slots.coord, Layout::right_to_left(Align::Center));
    coord_ui
        .add(
            egui::Label::new(
                RichText::new(content.coordinates)
                    .font(mono(11.0))
                    .color(tok.text),
            )
            .truncate(),
        )
        .on_hover_text(content.coordinates);
    ui.allocate_rect(bar, Sense::hover());
    Out { zoom, chip_clicked }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The room a chip is given in the tests of the layout.
    const CHIP_W: f32 = 130.0;

    fn bar(w: f32) -> Rect {
        Rect::from_min_size(Pos2::new(5.0, 100.0), Vec2::new(w, HEIGHT))
    }

    fn walk(s: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
        match s {
            egui::Shape::Text(t) => out.push((
                t.galley.job.text.clone(),
                t.galley.rect.translate(t.pos.to_vec2()).intersect(clip),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, clip, out)),
            _ => {}
        }
    }

    fn widths(s: &Slots) -> [f32; 5] {
        [s.hint, s.view, s.chips, s.selection, s.coord].map(|r| r.width())
    }

    #[test]
    fn a_wide_bar_has_the_fixed_slots_exactly() {
        let s = layout(bar(1600.0), 120.0, 0.0);
        let w = widths(&s);
        assert!(
            (w[0] - (1600.0 - 330.0 - 210.0 - 120.0)).abs() < 1e-3,
            "the hint takes the free width"
        );
        assert!((w[1] - 330.0).abs() < 1e-3);
        assert!((w[4] - 210.0).abs() < 1e-3);
        assert!(
            (w[3] - 120.0).abs() < 1e-3,
            "the selection takes its text width"
        );
        assert!(w[2].abs() < 1e-3, "no chips ask for no room");
    }

    #[test]
    fn the_slots_tile_the_bar_at_every_width_in_order() {
        for width in [
            0.0, 50.0, 300.0, 640.0, 790.0, 951.0, 1100.0, 1600.0, 4000.0,
        ] {
            for (sel, chips) in [
                (0.0, 0.0),
                (80.0, 260.0),
                (5000.0, 130.0),
                (f32::NAN, f32::NAN),
            ] {
                let b = bar(width);
                let s = layout(b, sel, chips);
                let rects = [s.hint, s.view, s.chips, s.selection, s.coord];
                assert!((rects[0].left() - b.left()).abs() < 1e-3);
                assert!((rects[4].right() - b.right()).abs() < 1e-3, "{width} {sel}");
                for pair in rects.windows(2) {
                    assert!(
                        (pair[0].right() - pair[1].left()).abs() < 1e-3,
                        "{width} {sel}: gap"
                    );
                }
                for r in rects {
                    assert!(r.width() >= -1e-3, "{width} {sel}: negative");
                    assert!((r.top() - 100.0).abs() < 1e-6 && (r.height() - HEIGHT).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn a_narrow_bar_shrinks_the_fixed_slots_together_and_keeps_room_for_the_rest() {
        let s = layout(bar(640.0), 0.0, 200.0);
        let w = widths(&s);
        let k = w[0] / 250.0;
        assert!(k < 1.0 && k > 0.0);
        assert!((w[1] / 330.0 - k).abs() < 1e-4 && (w[4] / 210.0 - k).abs() < 1e-4);
        assert!((w[2] - FLEX_MIN).abs() < 1e-3, "{w:?}");
        // Below the reserve the fixed slots vanish and the rest takes what there is.
        let s = layout(bar(100.0), 0.0, 200.0);
        assert!(widths(&s)[0].abs() < 1e-6);
        assert!((widths(&s)[2] - 100.0).abs() < 1e-3);
    }

    #[test]
    fn the_hint_slot_grows_with_the_bar_and_the_chips_keep_their_room() {
        let mut last = 0.0;
        for width in [1200.0, 1600.0, 2000.0, 3000.0, 4000.0] {
            let s = layout(bar(width), 60.0, 2.0 * CHIP_W);
            let w = widths(&s);
            assert!(w[0] > last, "{width}: the hint slot did not grow: {w:?}");
            assert!((w[2] - 2.0 * CHIP_W).abs() < 1e-3, "{width}: chips {w:?}");
            last = w[0];
        }
        // From the width where the three fixed slots fit, every point goes to the hint.
        let (a, b) = (
            widths(&layout(bar(1500.0), 0.0, 0.0))[0],
            widths(&layout(bar(1600.0), 0.0, 0.0))[0],
        );
        assert!((b - a - 100.0).abs() < 1e-3, "{a} {b}");
    }

    #[test]
    fn the_selection_never_takes_more_than_what_is_left() {
        let s = layout(bar(1000.0), 10_000.0, 0.0);
        let w = widths(&s);
        assert!(w[2].abs() < 1e-3, "chips are squeezed out first: {w:?}");
        assert!((w[3] - (1000.0 - 790.0)).abs() < 1e-3);
    }

    #[test]
    fn the_bar_draws_its_texts_inside_their_slots() {
        let ctx = egui::Context::default();
        let state = AnalysisState::NotRun;
        let chips = [StatusChip {
            name: "Timing",
            state: &state,
        }];
        let c = Content {
            hint: "Click to select",
            zoom: "412%",
            tool: "Select",
            mode: "Live",
            chips: &chips,
            selection: "Net · 7 pins",
            coordinates: "x 1 y 2 DBU",
        };
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 24.0))),
                ..Default::default()
            },
            |ui| {
                let _ = show(ui, &c);
            },
        );
        let mut texts = Vec::new();
        for s in &out.shapes {
            walk(&s.shape, s.clip_rect, &mut texts);
        }
        for want in [
            "Click to select",
            "412%",
            "Select",
            "Live",
            "Timing",
            "not run",
            "Net · 7 pins",
            "x 1 y 2 DBU",
        ] {
            assert!(
                texts.iter().any(|(t, r)| t == want && r.is_positive()),
                "{want} missing in {texts:?}"
            );
        }
        // The coordinates are in the last 210 points, the hint in the first 250.
        let find = |w: &str| {
            texts
                .iter()
                .find(|(t, _)| t == w)
                .map_or(Rect::NOTHING, |(_, r)| *r)
        };
        assert!(find("x 1 y 2 DBU").left() >= 1200.0 - COORD_W);
        assert!(find("Click to select").right() <= HINT_W);
        out.drop_without_applying_deltas();
    }

    #[test]
    fn chips_that_fit_keep_their_width_and_the_longest_are_cut_first() {
        assert_eq!(fit_widths(&[], 100.0, 6.0), Vec::<f32>::new());
        assert_eq!(fit_widths(&[50.0, 80.0], 200.0, 6.0), [50.0, 80.0]);
        // Too little room: the short chip keeps its width, the long ones share the rest.
        let w = fit_widths(&[40.0, 150.0, 150.0], 200.0, 6.0);
        assert!((w[0] - 40.0).abs() < 1e-4, "{w:?}");
        assert!(
            (w[1] - w[2]).abs() < 1e-4 && (w[1] - 74.0).abs() < 1e-4,
            "{w:?}"
        );
        assert!((w.iter().sum::<f32>() + 12.0 - 200.0).abs() < 1e-3, "{w:?}");
        // No room at all.
        assert_eq!(fit_widths(&[40.0, 40.0], 3.0, 6.0), [0.0, 0.0]);
    }

    /// Every text of the shapes with its whole width and the width left after the clip.
    fn walk_widths(s: &egui::Shape, clip: Rect, out: &mut Vec<(String, f32, f32)>) {
        match s {
            egui::Shape::Text(t) => {
                let r = t.galley.rect.translate(t.pos.to_vec2());
                out.push((
                    t.galley.job.text.clone(),
                    r.width(),
                    r.intersect(clip).width().max(0.0),
                ));
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk_widths(s, clip, out)),
            _ => {}
        }
    }

    /// The texts a bar of `width` draws for `chips`, each with its whole and its visible width.
    fn draw(width: f32, chips: &[StatusChip<'_>]) -> Vec<(String, f32, f32)> {
        let ctx = egui::Context::default();
        let c = Content {
            hint: "Click to select",
            zoom: "412%",
            tool: "Select",
            mode: "Live",
            chips,
            selection: "",
            coordinates: "x 1 y 2 DBU",
        };
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 24.0))),
                ..Default::default()
            },
            |ui| {
                let _ = show(ui, &c);
            },
        );
        let mut texts = Vec::new();
        for s in &out.shapes {
            walk_widths(&s.shape, s.clip_rect, &mut texts);
        }
        out.drop_without_applying_deltas();
        texts
    }

    #[test]
    fn a_long_chip_text_is_drawn_whole_when_there_is_room() {
        let timing = AnalysisState::Ready {
            version: 0,
            age_secs: 6.0 * 3600.0,
        };
        let cts = AnalysisState::NotRun;
        let chips = [
            StatusChip {
                name: "Timing",
                state: &timing,
            },
            StatusChip {
                name: "CTS",
                state: &cts,
            },
        ];
        let whole = timing.chip().text;
        assert!(whole.contains("6 h"), "{whole}");
        let texts = draw(1400.0, &chips);
        let found: Vec<_> = texts.iter().filter(|(t, _, _)| *t == whole).collect();
        assert_eq!(found.len(), 1, "the whole text {whole:?} in {texts:?}");
        // Nothing of it is clipped by the slot.
        assert!(
            (found[0].1 - found[0].2).abs() < 0.01 && found[0].2 > 10.0,
            "{found:?}"
        );
    }

    #[test]
    fn when_the_room_runs_out_the_text_ends_with_an_ellipsis_and_stays_in_the_slot() {
        let timing = AnalysisState::Ready {
            version: 0,
            age_secs: 6.0 * 3600.0,
        };
        let chips = [StatusChip {
            name: "Timing",
            state: &timing,
        }];
        let whole = timing.chip().text;
        // A bar so narrow that the fixed slots are gone and the chip has 100 points.
        let texts = draw(120.0, &chips);
        assert!(
            !texts.iter().any(|(t, _, _)| *t == whole),
            "{whole:?} was not cut in {texts:?}"
        );
        let cut: Vec<_> = texts
            .iter()
            .filter(|(t, _, _)| t.ends_with('\u{2026}') && whole.starts_with(&t[..t.len() - 3]))
            .collect();
        assert_eq!(cut.len(), 1, "{texts:?}");
        assert!(
            cut[0].0.chars().count() > 3,
            "some of the text stays: {cut:?}"
        );
        // The cut text is all visible in its slot.
        assert!((cut[0].1 - cut[0].2).abs() < 0.01, "{cut:?}");
    }
}
