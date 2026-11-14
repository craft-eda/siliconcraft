//! The parts of the Layers panel (the mock-up `SC.layerPanel` is the spec): the visible and the
//! selectable toggle, the row grid, the slider, the filter field, the preset chip, the solo
//! banner, the number-key hint, the tile loading cell and the fill option.
//!
//! Rows are laid out on one grid for every row of the panel: [`cells`] gives the rectangles of a
//! row from its rectangle, for the dock width and for the wide variant.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "screen points and percentages"
)]

use egui::{
    Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use super::pattern::{self, Pattern};
use super::{mono, motion, tokens};
use crate::kit::table::{selected_fill, zebra};

/// The width at which the panel takes the wide variant.
pub const WIDE_FROM: f32 = 600.0;
/// Row heights: a layer row, a cut row (thinner), a group header, an option row, the column header.
pub const ROW: f32 = 20.0;
pub const ROW_CUT: f32 = 17.0;
pub const ROW_GROUP: f32 = 24.0;
pub const ROW_OPT: f32 = 24.0;
pub const ROW_COLS: f32 = 24.0;
/// The columns of the grid.
const PAD_L: f32 = 6.0;
pub const PAD_R: f32 = 10.0;
const GAP: f32 = 4.0;
const W_VIS: f32 = 20.0;
const W_TWIST: f32 = 12.0;
const W_SWATCH: f32 = 16.0;
const W_KEY: f32 = 16.0;
const W_COUNT: f32 = 50.0;
const W_KEY_WIDE: f32 = 18.0;
const W_FILL: f32 = 58.0;
const W_OPACITY: f32 = 104.0;
const W_SHAPES: f32 = 58.0;
const W_TILES: f32 = 84.0;
/// The room the loading cell takes in the dock variant: spinner, bar and percent.
pub const LOAD_W: f32 = 70.0;
/// Where the text of an option row and of an empty group starts (under the name).
pub const OPT_INDENT: f32 = 62.0;

/// The rectangles of the cells of a row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cells {
    pub vis: Rect,
    pub pick: Rect,
    pub twist: Rect,
    pub swatch: Rect,
    pub name: Rect,
    /// The loading cell (dock variant), right aligned before the key.
    pub load: Rect,
    /// The fill choice (wide variant).
    pub fill: Rect,
    /// The opacity slider (wide variant).
    pub opacity: Rect,
    pub key: Rect,
    /// The count, and in the wide variant the shapes column.
    pub count: Rect,
    /// The tiles column (wide variant).
    pub tiles: Rect,
}

/// The cells of `row` (a full-width rectangle). `load_w` is the width of the loading cell when
/// the row has one, else 0.
#[must_use]
pub fn cells(row: Rect, wide: bool, load_w: f32) -> Cells {
    let cell =
        |x0: f32, w: f32| Rect::from_min_size(Pos2::new(x0, row.top()), Vec2::new(w, row.height()));
    let mut x = row.left() + PAD_L;
    let vis = cell(x, W_VIS);
    x += W_VIS + GAP;
    let pick = cell(x, W_VIS);
    x += W_VIS + GAP;
    let twist = cell(x, W_TWIST);
    x += W_TWIST + GAP;
    let swatch = cell(x, W_SWATCH);
    x += W_SWATCH + GAP;
    let right = row.right() - PAD_R;
    let empty = Rect::from_min_size(row.right_top(), Vec2::ZERO);
    if wide {
        let tiles = cell(right - W_TILES, W_TILES);
        let count = cell(tiles.left() - GAP - W_SHAPES, W_SHAPES);
        let key = cell(count.left() - GAP - W_KEY_WIDE, W_KEY_WIDE);
        let opacity = cell(key.left() - GAP - W_OPACITY, W_OPACITY);
        let fill = cell(opacity.left() - GAP - W_FILL, W_FILL);
        let name = Rect::from_min_max(
            Pos2::new(x, row.top()),
            Pos2::new(fill.left() - GAP, row.bottom()),
        );
        Cells {
            vis,
            pick,
            twist,
            swatch,
            name,
            load: empty,
            fill,
            opacity,
            key,
            count,
            tiles,
        }
    } else {
        let count = cell(right - W_COUNT, W_COUNT);
        let key = cell(count.left() - GAP - W_KEY, W_KEY);
        let load = cell(key.left() - GAP - load_w, load_w);
        let end = if load_w > 0.0 {
            load.left()
        } else {
            key.left()
        } - GAP;
        let name = Rect::from_min_max(Pos2::new(x, row.top()), Pos2::new(end, row.bottom()));
        Cells {
            vis,
            pick,
            twist,
            swatch,
            name,
            load,
            fill: empty,
            opacity: empty,
            key,
            count,
            tiles: empty,
        }
    }
}

/// Allocates a full-width row of `height` and paints its background: the full-row zebra on every
/// second row, the neutral tint on the current row.
pub fn row(ui: &mut Ui, height: f32, index: usize, current: bool) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let t = tokens(ui.ctx());
    if current {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, selected_fill(&t));
    } else if index % 2 == 1 {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, zebra(&t));
    }
    rect
}

/// The state of a visible toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vis {
    On,
    Off,
    /// A group with some rows on and some off.
    Mixed,
    /// On, but another layer is soloed.
    Suspended,
    /// The layer that is alone on screen.
    Solo,
}

/// The state of a selectable toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    On,
    /// Crossed pointer: drawn, not picked.
    Off,
    Mixed,
    /// The row is hidden: greyed, keeps its setting, does not click.
    Na,
    /// The row cannot be picked: nothing is drawn.
    None,
}

fn hit(ui: &mut Ui, rect: Rect, id: egui::Id, sense: Sense) -> Response {
    ui.interact(rect, id, sense)
}

fn button_back(ui: &Ui, resp: &Response, rect: Rect) {
    if resp.hovered() {
        let t = tokens(ui.ctx());
        ui.painter().rect_filled(
            Rect::from_center_size(rect.center(), Vec2::new(W_VIS, 18.0)),
            CornerRadius::same(4),
            t.tool_active,
        );
    }
}

/// The eye of a row; `tip` is its hover text.
pub fn vis_button(ui: &mut Ui, rect: Rect, id: egui::Id, state: Vis, tip: &str) -> Response {
    let resp = hit(ui, rect, id, Sense::click());
    button_back(ui, &resp, rect);
    let t = tokens(ui.ctx());
    let (icon, tint) = match state {
        Vis::On => ("eye", t.icon),
        Vis::Off => ("eye-off", t.text_disabled),
        Vis::Mixed => ("eye-mixed", t.text_dim),
        Vis::Suspended => ("eye", t.text_disabled.gamma_multiply(0.7)),
        Vis::Solo => ("eye", t.accent),
    };
    let at = Rect::from_center_size(rect.center(), Vec2::splat(14.0));
    sc_craft_adapter::icons::paint(ui, icon, at, tint);
    resp.on_hover_text(tip)
}

/// The pointer of a row; a greyed or absent one does not click.
pub fn pick_button(ui: &mut Ui, rect: Rect, id: egui::Id, state: Pick, tip: &str) -> Response {
    let clickable = !matches!(state, Pick::Na | Pick::None);
    let resp = hit(
        ui,
        rect,
        id,
        if clickable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if state == Pick::None {
        return resp;
    }
    if clickable {
        button_back(ui, &resp, rect);
    }
    let t = tokens(ui.ctx());
    let tint = match state {
        Pick::On => t.icon,
        Pick::Off => t.text_disabled,
        Pick::Mixed => t.text_dim,
        Pick::Na => t.text_disabled.gamma_multiply(0.35),
        Pick::None => unreachable!("returned above"),
    };
    let at = Rect::from_center_size(rect.center(), Vec2::splat(13.0));
    let icon = match state {
        Pick::Off => "pointer-off",
        Pick::Mixed => "pointer-mixed",
        _ => "pointer",
    };
    sc_craft_adapter::icons::paint(ui, icon, at, tint);
    resp.on_hover_text(tip)
}

/// The twist chevron of a row that expands (right when closed, down when open).
pub fn twist(ui: &mut Ui, rect: Rect, id: egui::Id, open: bool) -> Response {
    let resp = hit(ui, rect, id, Sense::click());
    let t = tokens(ui.ctx());
    sc_craft_adapter::icons::paint(
        ui,
        if open {
            "chevron-down"
        } else {
            "chevron-right"
        },
        Rect::from_center_size(rect.center(), Vec2::splat(12.0)),
        t.text_dim,
    );
    resp
}

/// A number-key hint: the digit in a small box (`0` for the tenth metal).
pub fn key_hint(ui: &Ui, rect: Rect, key: u8, dim: bool) {
    let t = tokens(ui.ctx());
    let b = Rect::from_center_size(rect.center(), Vec2::splat(14.0));
    let color = if dim { t.text_disabled } else { t.text_dim };
    ui.painter().rect_stroke(
        b,
        CornerRadius::same(3),
        Stroke::new(1.0, t.divider),
        StrokeKind::Inside,
    );
    ui.painter().text(
        b.center(),
        egui::Align2::CENTER_CENTER,
        if key == 10 { 0 } else { key }.to_string(),
        mono(9.5),
        color,
    );
}

/// The loading cell of a row: a spinner, a bar and the percent, right aligned in `rect`.
pub fn load_cell(ui: &Ui, rect: Rect, pct: u8) {
    let t = tokens(ui.ctx());
    let text = format!("{pct}%");
    let galley = ui.painter().layout_no_wrap(text, mono(10.5), t.text_dim);
    let right = rect.right() - 4.0;
    let text_pos = Pos2::new(
        right - galley.size().x,
        rect.center().y - galley.size().y / 2.0,
    );
    let bar = Rect::from_min_size(
        Pos2::new(text_pos.x - 5.0 - 22.0, rect.center().y - 1.5),
        Vec2::new(22.0, 3.0),
    );
    ui.painter().galley(text_pos, galley, t.text_dim);
    ui.painter()
        .rect_filled(bar, CornerRadius::same(2), t.divider);
    let done = Rect::from_min_size(
        bar.min,
        Vec2::new(bar.width() * f32::from(pct) / 100.0, 3.0),
    );
    ui.painter()
        .rect_filled(done, CornerRadius::same(2), t.text);
    let c = Pos2::new(bar.left() - 5.0 - 4.0, rect.center().y);
    spinner(ui, c, 4.0, t.text_dim);
}

/// A small spinner: a ring with an arc that turns (static with reduced motion).
pub fn spinner(ui: &Ui, c: Pos2, r: f32, color: Color32) {
    let ring = Stroke::new(1.2, color.gamma_multiply(0.3));
    ui.painter().circle_stroke(c, r, ring);
    let start = motion::spinner_angle(ui.ctx()).unwrap_or(0.0);
    let pts = super::chip::arc_points(c, r, start, std::f32::consts::FRAC_PI_2 * 1.4, 8);
    ui.painter()
        .add(egui::Shape::line(pts, Stroke::new(1.2, color)));
}

/// The slider of the opacity: a track, the filled part and a knob. Steps of 5 percent. Returns
/// true when the value changed.
pub fn slider(ui: &mut Ui, rect: Rect, id: egui::Id, value: &mut u8) -> bool {
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    let t = tokens(ui.ctx());
    let mut changed = false;
    if (resp.clicked() || resp.dragged())
        && let Some(p) = resp.interact_pointer_pos()
    {
        let f = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        let v = ((f * 20.0).round() * 5.0) as u8;
        if v != *value {
            *value = v;
            changed = true;
        }
    }
    let y = rect.center().y;
    let track = Rect::from_min_max(
        Pos2::new(rect.left(), y - 1.0),
        Pos2::new(rect.right(), y + 1.0),
    );
    ui.painter()
        .rect_filled(track, CornerRadius::same(1), t.divider);
    let x = rect.left() + rect.width() * f32::from(*value) / 100.0;
    let fill = Rect::from_min_max(track.min, Pos2::new(x, y + 1.0));
    ui.painter()
        .rect_filled(fill, CornerRadius::same(1), t.text_dim);
    ui.painter().circle_filled(Pos2::new(x, y), 5.0, t.text);
    resp.on_hover_text("Opacity")
        .widget_info(|| egui::WidgetInfo::slider(true, f64::from(*value), "Opacity"));
    changed
}

/// The percent after a slider.
pub fn percent(ui: &Ui, rect: Rect, v: u8) {
    let t = tokens(ui.ctx());
    ui.painter().text(
        Pos2::new(rect.right(), rect.center().y),
        egui::Align2::RIGHT_CENTER,
        format!("{v}%"),
        mono(11.0),
        t.text,
    );
}

/// A fill option: a swatch and a label (or the swatch alone when `label` is empty), bordered,
/// highlighted when it is the choice. Returns the click.
#[allow(
    clippy::too_many_arguments,
    reason = "one option: where, what it draws and its state"
)]
pub fn fill_option(
    ui: &mut Ui,
    id: egui::Id,
    rect: Rect,
    pattern: Pattern,
    color: Color32,
    tier: u8,
    label: &str,
    on: bool,
    tip: &str,
) -> Response {
    let t = tokens(ui.ctx());
    let resp = ui.interact(rect, id, Sense::click());
    let back = if on {
        t.accent.gamma_multiply(0.16)
    } else {
        t.input
    };
    let border = if on { t.accent } else { t.input_border };
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        back,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    let side = if label.is_empty() { 10.0 } else { 12.0 };
    let sw = Rect::from_min_size(
        Pos2::new(
            rect.left() + if label.is_empty() { 3.0 } else { 4.0 },
            rect.center().y - side / 2.0,
        ),
        Vec2::splat(side),
    );
    pattern::paint(ui, sw, pattern, color, tier);
    if !label.is_empty() {
        ui.painter().text(
            Pos2::new(sw.right() + 5.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            FontId::proportional(11.5),
            if on { t.text_strong } else { t.text_dim },
        );
    }
    resp.on_hover_text(tip)
}

/// The width a labelled fill option needs.
#[must_use]
pub fn fill_option_width(ui: &Ui, label: &str) -> f32 {
    let t = tokens(ui.ctx());
    let g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(11.5), t.text);
    4.0 + 12.0 + 5.0 + g.size().x + 7.0
}

/// A chip of the preset rows: bordered, with an optional icon, highlighted when active, dashed for
/// the Save chip. Returns the response.
pub fn chip(
    ui: &mut Ui,
    icon: Option<&str>,
    label: &str,
    on: bool,
    dashed: bool,
    enabled: bool,
) -> Response {
    let t = tokens(ui.ctx());
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::proportional(12.0),
        if on {
            t.text_strong
        } else if dashed {
            t.text_dim
        } else {
            t.text
        },
    );
    let lead = if icon.is_some() { 11.0 + 4.0 } else { 0.0 };
    let size = Vec2::new(7.0 + lead + galley.size().x + 7.0, 19.0);
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && resp.hovered();
    let back = if on {
        t.accent.gamma_multiply(0.16)
    } else if hovered {
        t.hover
    } else {
        Color32::TRANSPARENT
    };
    let border = if on {
        t.accent.gamma_multiply(0.6)
    } else {
        t.input_border
    };
    ui.painter().rect_filled(rect, CornerRadius::same(4), back);
    if dashed {
        let r = rect.shrink(0.5);
        let stroke = Stroke::new(1.0, border);
        for [a, b] in [
            [r.left_top(), r.right_top()],
            [r.right_top(), r.right_bottom()],
            [r.right_bottom(), r.left_bottom()],
            [r.left_bottom(), r.left_top()],
        ] {
            ui.painter()
                .extend(egui::Shape::dashed_line(&[a, b], stroke, 3.0, 2.0));
        }
    } else {
        ui.painter().rect_stroke(
            rect.shrink(0.5),
            CornerRadius::same(4),
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
    }
    if let Some(name) = icon {
        sc_craft_adapter::icons::paint(
            ui,
            name,
            Rect::from_center_size(
                Pos2::new(rect.left() + 7.0 + 5.5, rect.center().y),
                Vec2::splat(11.0),
            ),
            if on { t.accent } else { t.text_dim },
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

fn filter_focus_key() -> egui::Id {
    egui::Id::unique("layers-filter-focus-pass")
}

fn note_filter_focus(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(filter_focus_key(), pass));
}

/// True when the filter field had the keyboard in this pass or the one before: an Escape then was
/// for the field and not for the canvas (which would end a solo with it).
#[must_use]
pub fn filter_had_focus(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<u64>(filter_focus_key()))
        .is_some_and(|p| now.saturating_sub(p) <= 1)
}

/// How far the text of a field is raised on a high-density screen, in points: the line box is
/// placed on whole physical pixels there and the ink of the mono font ends up half a point below the
/// field's centre line (at density 1 it is centred).
const TEXT_RAISE_HIDPI: f32 = 1.0;

/// The filter field: a funnel, the text in the data font and a clear button when it is not
/// empty. Escape in the field clears it. Returns true when the text changed.
pub fn filter_field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> bool {
    let t = tokens(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
    let id = ui.scope_id().with("layer-filter");
    let focused = ui.memory(|m| m.has_focus(id));
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        t.input,
        Stroke::new(1.0, if focused { t.accent } else { t.input_border }),
        StrokeKind::Inside,
    );
    sc_craft_adapter::icons::paint(
        ui,
        "funnel",
        Rect::from_center_size(
            Pos2::new(rect.left() + 7.0 + 6.0, rect.center().y),
            Vec2::splat(12.0),
        ),
        t.text_dim,
    );
    let raise = if ui.ctx().pixels_per_point() >= 2.0 {
        TEXT_RAISE_HIDPI
    } else {
        0.0
    };
    let clear_w = if text.is_empty() { 0.0 } else { 19.0 };
    let edit_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 7.0 + 12.0 + 6.0, rect.top() + 1.0 - raise),
        Pos2::new(rect.right() - 3.0 - clear_w, rect.bottom() - 1.0 - raise),
    );
    let mut changed = false;
    // The text is laid out in a box of exactly the size of the field and clipped to it, so a
    // long text or the focus never makes the field grow and push what follows.
    // The text sits in a child of exactly the size of the field, clipped to it. The child is not
    // allocated in the parent, so whether the text is empty or has the focus moves nothing after
    // the field.
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(edit_rect));
    inner.set_clip_rect(inner.clip_rect().intersect(edit_rect));
    let resp = inner.add_sized(
        edit_rect.size(),
        egui::TextEdit::singleline(text)
            .id(id)
            .frame(egui::Frame::NONE)
            .font(mono(12.0))
            .clip_text(true)
            .align(egui::Align2::LEFT_CENTER),
    );
    // The placeholder is painted here, on the centre line of the field, not by the text edit, whose
    // own placement of it differs from that of the typed text by a rounding step.
    if text.is_empty() {
        ui.painter().text(
            Pos2::new(
                edit_rect.left() + 4.0,
                rect.center().y + if raise > 0.0 { 0.25 } else { 1.0 },
            ),
            egui::Align2::LEFT_CENTER,
            hint,
            mono(12.0),
            t.text_disabled,
        );
    }
    changed |= resp.changed();
    // Escape takes the focus from the field at the start of the pass, so the field has lost it
    // in the frame of the key: that frame still clears the text.
    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
    if resp.has_focus() || (resp.lost_focus() && esc) {
        note_filter_focus(ui.ctx());
    }
    if (resp.has_focus() || resp.lost_focus()) && esc && !text.is_empty() {
        text.clear();
        changed = true;
    }
    if !text.is_empty() {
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
        if r.on_hover_text("Clear filter").clicked() {
            text.clear();
            changed = true;
        }
    }
    changed
}

/// The solo banner: the target icon, "Solo name", the hint and a Restore button. Returns true when
/// Restore is clicked.
pub fn solo_banner(ui: &mut Ui, name: &str) -> bool {
    let t = tokens(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, t.accent.gamma_multiply(0.16));
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, t.divider),
    );
    sc_craft_adapter::icons::paint(
        ui,
        "locate",
        Rect::from_center_size(
            Pos2::new(rect.left() + 10.0 + 6.5, rect.center().y),
            Vec2::splat(13.0),
        ),
        t.accent,
    );
    // One baseline for all three texts.
    let base = rect.center().y + 4.5;
    let mut x = rect.left() + 10.0 + 13.0 + 7.0;
    let put = |ui: &Ui, x: f32, text: &str, font: FontId, color: Color32| {
        let r = ui.painter().text(
            Pos2::new(x, base),
            egui::Align2::LEFT_BOTTOM,
            text,
            font,
            color,
        );
        r.width()
    };
    x += put(ui, x, "Solo ", FontId::proportional(12.0), t.text);
    x += put(ui, x, name, mono(11.5), t.text_strong) + 7.0;
    // The Restore button at the right; the hint takes what is left, cut to it.
    let btn_w = 56.0;
    let btn = Rect::from_min_size(
        Pos2::new(rect.right() - 6.0 - btn_w, rect.center().y - 10.0),
        Vec2::new(btn_w, 20.0),
    );
    let hint_rect = Rect::from_min_max(
        Pos2::new(x, rect.top()),
        Pos2::new(btn.left() - 7.0, rect.bottom()),
    );
    let hint = ui.painter().with_clip_rect(hint_rect);
    hint.text(
        Pos2::new(x, base),
        egui::Align2::LEFT_BOTTOM,
        "Esc or Alt-click to restore",
        FontId::proportional(12.0),
        t.text_dim,
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(btn), |ui| {
        super::controls::button(ui, None, "Restore", true)
    })
    .inner
    .clicked()
}

/// A control of independent toggles in one segmented frame (Signal, Power, Obstructions): returns
/// the index clicked.
pub fn toggle_segments(ui: &mut Ui, items: &[(&str, bool)]) -> Option<usize> {
    let t = tokens(ui.ctx());
    let font = FontId::proportional(11.5);
    let galleys: Vec<_> = items
        .iter()
        .map(|(n, _)| {
            ui.painter()
                .layout_no_wrap((*n).to_owned(), font.clone(), t.text_dim)
        })
        .collect();
    let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 16.0).collect();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(widths.iter().sum(), 20.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        t.input,
        Stroke::new(1.0, t.input_border),
        StrokeKind::Inside,
    );
    let mut x = rect.left();
    let mut clicked = None;
    for (i, ((_, on), (g, w))) in items
        .iter()
        .zip(galleys.into_iter().zip(&widths))
        .enumerate()
    {
        let cell = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(*w, rect.height()));
        let r = ui.interact(cell, resp.id.with(i), Sense::click());
        if r.clicked() {
            clicked = Some(i);
        }
        let back = if *on {
            t.accent
        } else if r.hovered() {
            t.hover
        } else {
            Color32::TRANSPARENT
        };
        ui.painter()
            .rect_filled(cell.shrink(1.0), CornerRadius::same(4), back);
        let color = if *on {
            super::on_accent(&t)
        } else if r.hovered() {
            t.text
        } else {
            t.text_dim
        };
        ui.painter().galley_with_override_text_color(
            Pos2::new(x + 8.0, cell.center().y - g.size().y / 2.0),
            g,
            color,
        );
        if i > 0 {
            ui.painter().vline(
                x,
                rect.y_range().shrink(1.0),
                Stroke::new(1.0, t.input_border),
            );
        }
        x += w;
    }
    clicked
}

/// A count in the panel: grouped thousands below 10 000, then three significant digits with
/// `k` or `M` (`1 842`, `18.4 k`, `212 k`, `1.94 M`).
#[must_use]
pub fn count_text(n: u64) -> String {
    let sig3 = |x: f64| {
        if x >= 100.0 {
            format!("{x:.0}")
        } else if x >= 10.0 {
            format!("{x:.1}")
        } else {
            format!("{x:.2}")
        }
    };
    if n < 10_000 {
        super::axis::group(n)
    } else if n < 1_000_000 {
        format!("{} k", sig3(n as f64 / 1e3))
    } else if n < 1_000_000_000 {
        format!("{} M", sig3(n as f64 / 1e6))
    } else {
        format!("{} G", sig3(n as f64 / 1e9))
    }
}

/// A byte size for the Tiles column and the footer: megabytes with one decimal (`21.3 MB`,
/// `0.3 MB`).
#[must_use]
pub fn bytes_text(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1e6)
}

/// A ghost button with a muted label (the Show all and Hide all of the column header): the label
/// is dim, a hover tints the button.
pub fn ghost_dim(ui: &mut Ui, label: &str) -> Response {
    let t = tokens(ui.ctx());
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), FontId::proportional(12.0), t.text_dim);
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(galley.size().x + 14.0, super::controls::ICON_BUTTON),
        Sense::click(),
    );
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(5), t.hover);
    }
    let color = if resp.hovered() { t.text } else { t.text_dim };
    ui.painter().galley_with_override_text_color(
        Pos2::new(rect.left() + 7.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    resp
}

/// A select of the kit: a ghost button with the current choice and a chevron that opens a menu of
/// `items`. Returns the index chosen.
pub fn ghost_select(
    ui: &mut Ui,
    current: &str,
    items: &[&str],
    width: f32,
    tip: &str,
) -> Option<usize> {
    let t = tokens(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(4), t.hover);
    }
    ui.painter().text(
        Pos2::new(rect.left() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        current,
        FontId::proportional(12.0),
        t.text,
    );
    sc_craft_adapter::icons::paint(
        ui,
        "chevron-down",
        Rect::from_center_size(
            Pos2::new(rect.right() - 12.0, rect.center().y),
            Vec2::splat(12.0),
        ),
        t.text_dim,
    );
    let mut picked = None;
    egui::Popup::menu(&resp).show(|ui| {
        for (i, item) in items.iter().enumerate() {
            if ui.selectable_label(*item == current, *item).clicked() {
                picked = Some(i);
                ui.close();
            }
        }
    });
    let _ = resp.on_hover_text(tip);
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        ctx: &egui::Context,
        text: &mut String,
        events: Vec<egui::Event>,
        focus: bool,
    ) -> bool {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
            events,
            ..egui::RawInput::default()
        };
        let mut changed = false;
        let mut out = ctx.run_ui(input, |ui| {
            if focus {
                let id = ui.scope_id().with("layer-filter");
                ui.memory_mut(|m| m.request_focus(id));
            }
            changed = filter_field(ui, text, "Filter: met, via, pins", 250.0);
        });
        out.textures_delta.clear();
        changed
    }

    fn escape() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn escape_in_the_filter_field_clears_it_and_the_canvas_knows_the_key_was_the_fields() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        frame(&ctx, &mut text, vec![], true);
        let changed = frame(
            &ctx,
            &mut text,
            vec![egui::Event::Text("met".into())],
            false,
        );
        assert!(changed && text == "met", "typed: {text:?}");
        assert!(filter_had_focus(&ctx));
        let changed = frame(&ctx, &mut text, vec![escape()], false);
        assert!(changed && text.is_empty(), "Escape cleared it: {text:?}");
        assert!(
            filter_had_focus(&ctx),
            "the pass of the key is marked, so the canvas leaves a solo alone"
        );
        // Many passes later nothing is marked any more.
        for _ in 0..3 {
            frame(&ctx, &mut text, vec![], false);
        }
        assert!(!filter_had_focus(&ctx));
    }

    #[test]
    fn the_filter_field_keeps_its_width_with_text_and_focus_and_the_clear_stays_inside() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let run = |text: &mut String, focus: bool| {
            let mut after = Rect::NOTHING;
            let mut field = Rect::NOTHING;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
                ..egui::RawInput::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if focus {
                        let id = ui.scope_id().with("layer-filter");
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    let start = ui.cursor().min;
                    filter_field(ui, text, "Filter: met, via, pins", 200.0);
                    field = Rect::from_min_max(start, Pos2::new(ui.cursor().min.x, start.y + 22.0));
                    after = ui
                        .allocate_exact_size(Vec2::new(104.0, 22.0), Sense::hover())
                        .0;
                });
            });
            out.textures_delta.clear();
            (field, after)
        };
        let (empty_field, empty_after) = run(&mut text, false);
        text.push_str(&"met".repeat(30));
        let _ = run(&mut text, true);
        let (typed_field, typed_after) = run(&mut text, true);
        assert_eq!(typed_field.width(), empty_field.width());
        assert_eq!(
            typed_after.min.x, empty_after.min.x,
            "what follows does not move"
        );
    }

    /// The vertical centre of every text of the field (the placeholder, the typed text, the icon)
    /// is the centre of the field, within half a point.
    #[test]
    fn the_text_and_the_placeholder_sit_on_the_centre_line_of_the_field() {
        fn centres(shape: &egui::Shape, out: &mut Vec<(String, f32)>) {
            match shape {
                egui::Shape::Text(t) => {
                    // The ink of the glyphs: the box of their bitmaps, not of the line.
                    let (mut top, mut bottom) = (f32::MAX, f32::MIN);
                    for row in &t.galley.rows {
                        for g in &row.glyphs {
                            if g.uv_rect.is_nothing() {
                                continue;
                            }
                            let y = t.pos.y + row.pos.y + g.pos.y + g.uv_rect.offset.y;
                            top = top.min(y);
                            bottom = bottom.max(y + g.uv_rect.size.y);
                        }
                    }
                    out.push((t.galley.job.text.clone(), f32::midpoint(top, bottom)));
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| centres(s, out)),
                _ => {}
            }
        }
        for (typed, ppp) in [("", 1.0), ("xoxo", 1.0), ("", 2.0), ("xoxo", 2.0)] {
            let ctx = egui::Context::default();
            sc_craft_adapter::theme::install_fonts(&ctx);
            ctx.set_pixels_per_point(ppp);
            let mut text = typed.to_owned();
            let mut found = Vec::new();
            let mut field_y = 0.0;
            for _ in 0..2 {
                found.clear();
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
                        ..egui::RawInput::default()
                    },
                    |ui| {
                        ui.add_space(30.0);
                        field_y = ui.cursor().min.y + 11.0;
                        filter_field(ui, &mut text, "Filter: xoxo", 200.0);
                    },
                );
                for c in &out.shapes {
                    centres(&c.shape, &mut found);
                }
                out.textures_delta.clear();
            }
            let want = if typed.is_empty() {
                "Filter: xoxo"
            } else {
                typed
            };
            let (_, y) = found
                .iter()
                .find(|(t, _)| t == want)
                .unwrap_or_else(|| panic!("no `{want}` in {found:?}"));
            assert!(
                (y - field_y).abs() <= 0.5 + 1e-3,
                "`{want}` at density {ppp} is centred at {y}, the field at {field_y}"
            );
        }
    }

    #[test]
    fn a_field_that_is_not_focused_ignores_escape() {
        let ctx = egui::Context::default();
        let mut text = "met".to_owned();
        frame(&ctx, &mut text, vec![], false);
        frame(&ctx, &mut text, vec![escape()], false);
        assert_eq!(text, "met");
        assert!(!filter_had_focus(&ctx));
    }

    #[test]
    fn a_size_is_always_megabytes_with_one_decimal() {
        assert_eq!(bytes_text(21_300_000), "21.3 MB");
        assert_eq!(bytes_text(300_000), "0.3 MB");
        assert_eq!(bytes_text(0), "0.0 MB");
    }
}
