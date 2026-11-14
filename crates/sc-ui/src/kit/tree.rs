//! The parts of the hierarchy browser: the indent guides and twist of a tree row, the colour slot,
//! the share bar, the pager line, the palette popover and the legend of the colours over the canvas.
//! The mock-up `components.html` is the spec (`tree`, `cslot`, `share`, `pop`, `pal`, `pager`,
//! `legend`); every colour is a chrome token or one of the twelve hues the caller passes.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "screen points from small counts"
)]

use std::collections::BTreeSet;

use egui::{
    Align2, Color32, CornerRadius, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui,
    Vec2,
};

use super::{mono, tokens};

/// The width of one level of the indent guides.
pub const GUIDE: f32 = 12.0;
/// The side of a colour slot.
pub const SLOT: f32 = 12.0;
/// The width of the twist.
pub const TWIST: f32 = 14.0;
/// The width of the track of a share bar.
pub const SHARE_W: f32 = 16.0;

/// How a row shows its colour.
#[derive(Clone, Debug, PartialEq)]
pub enum SlotKind {
    /// The row's own colour: filled.
    Own(Color32),
    /// The colour of an ancestor, named: an outline with a light tint.
    Inherited(Color32, String),
    /// No colour: a dashed empty slot, drawn on hover and on a selected row.
    Empty,
}

/// The indent guides of a row `depth` levels down: a thin vertical line in each level.
pub fn guides(ui: &mut Ui, depth: u32) {
    if depth == 0 {
        return;
    }
    let t = tokens(ui.ctx());
    let h = ui.available_height().max(18.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(GUIDE * depth as f32, h), Sense::hover());
    for i in 0..depth {
        let x = rect.left() + GUIDE * i as f32 + 5.5;
        ui.painter().vline(
            x,
            rect.top() - 1.0..=rect.bottom() + 1.0,
            Stroke::new(1.0, t.divider),
        );
    }
}

/// The twist of a row: a chevron for a node with children (a click asks the caller to toggle), an
/// empty space for a leaf.
pub fn twist(ui: &mut Ui, id: egui::Id, open: bool, has_children: bool) -> Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(TWIST, 18.0), Sense::hover());
    if !has_children {
        return ui.interact(rect, id, Sense::hover());
    }
    super::layers::twist(ui, rect, id, open)
}

/// The colour slot of a row. `ghost` draws the empty slot (the pointer is on the row or the row is
/// selected); `open` marks the slot whose palette is shown. The response clicks to open the
/// palette.
pub fn slot(ui: &mut Ui, id: egui::Id, kind: &SlotKind, ghost: bool, open: bool) -> Response {
    let t = tokens(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(SLOT + 4.0), Sense::hover());
    let resp = ui.interact(rect, id, Sense::click());
    let r = Rect::from_center_size(rect.center(), Vec2::splat(SLOT));
    let radius = CornerRadius::same(2);
    match kind {
        SlotKind::Own(c) => {
            ui.painter().rect_filled(r, radius, *c);
            ui.painter()
                .rect_stroke(r, radius, Stroke::new(1.0, t.divider), StrokeKind::Inside);
        }
        SlotKind::Inherited(c, _) => {
            ui.painter().rect_filled(r, radius, c.gamma_multiply(0.14));
            ui.painter()
                .rect_stroke(r, radius, Stroke::new(1.5, *c), StrokeKind::Inside);
        }
        SlotKind::Empty => {
            if ghost || open || resp.hovered() {
                dashed_rect(ui, r, Stroke::new(1.0, t.button_border));
            }
        }
    }
    if open {
        ui.painter().rect_stroke(
            r.expand(2.5),
            CornerRadius::same(3),
            Stroke::new(2.0, t.accent),
            StrokeKind::Inside,
        );
    }
    match kind {
        SlotKind::Inherited(_, from) => resp.on_hover_text(format!("Inherited from {from}")),
        SlotKind::Empty => resp.on_hover_text("Assign a colour"),
        SlotKind::Own(_) => resp.on_hover_text("Colour"),
    }
}

fn dashed_rect(ui: &Ui, r: Rect, stroke: Stroke) {
    let pts = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
        r.left_top(),
    ];
    for s in egui::Shape::dashed_line(&pts, stroke, 2.0, 2.0) {
        ui.painter().add(s);
    }
}

/// The text of a share: one decimal below 10, whole above.
#[must_use]
pub fn share_text(p: f64) -> String {
    if p >= 10.0 {
        format!("{p:.0}")
    } else {
        format!("{p:.1}")
    }
}

/// The share bar and its value, right aligned: a 16 point track with a bar of the share, the value
/// in the data font.
pub fn share(ui: &mut Ui, percent: f64, selected: bool) {
    let t = tokens(ui.ctx());
    ui.add(
        egui::Label::new(
            RichText::new(share_text(percent))
                .font(mono(10.5))
                .color(t.text_dim),
        )
        .selectable(false),
    );
    let (rect, _) = ui.allocate_exact_size(Vec2::new(SHARE_W, 5.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(1), t.divider);
    let w = ((percent / 100.0).clamp(0.0, 1.0) as f32 * SHARE_W).max(1.0);
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min, Vec2::new(w, 5.0)),
        CornerRadius::same(1),
        if selected { t.text } else { t.text_dim },
    );
}

/// A link: text underlined in the text colour, a click target.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    let t = tokens(ui.ctx());
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), egui::FontId::proportional(11.5), t.text);
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::click());
    let y = rect.bottom() + 1.0;
    ui.painter().galley(rect.min, galley, t.text);
    ui.painter()
        .hline(rect.x_range(), y, Stroke::new(1.0, t.button_border));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// The pager line under a table: a divider, then `left` text and `right` actions.
pub fn pager(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    let t = tokens(ui.ctx());
    let y = ui.cursor().top();
    ui.painter()
        .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, t.divider));
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            egui::Sides::new()
                .height(22.0)
                .spacing(8.0)
                .shrink_left()
                .truncate()
                .show(
                    ui,
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        left(ui);
                    },
                    right,
                );
        });
}

/// What the palette popover is asked for.
pub struct PaletteSpec<'a> {
    /// The instance the palette is for.
    pub title: &'a str,
    /// The hue of the node's own colour.
    pub current: Option<u8>,
    /// The hues in use somewhere.
    pub used: &'a BTreeSet<u8>,
    /// The children (the count of `Colour children`).
    pub children: u32,
    /// The text of the field of `Colour by depth below`.
    pub depth: &'a mut String,
    /// The twelve hues.
    pub hues: &'a [Color32; 12],
}

/// What the palette popover reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteAct {
    /// Nothing yet.
    None,
    /// A hue was picked.
    Pick(u8),
    /// `No colour`, and `Clear colour`.
    Clear,
    /// `Colour children`.
    Children,
    /// `Colour by depth below` with the number in the field.
    DepthBelow,
    /// `Clear colours below`.
    ClearBelow,
    /// A click outside the popover, or Escape.
    Close,
}

/// The width of the popover.
pub const POPOVER_W: f32 = 216.0;

fn item(ui: &mut Ui, label: &str, hint: Option<&str>) -> Response {
    let t = tokens(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(POPOVER_W - 2.0, 24.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, t.hover);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    ui.painter().text(
        Pos2::new(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.0),
        t.text,
    );
    if let Some(h) = hint {
        ui.painter().text(
            Pos2::new(rect.right() - 10.0, rect.center().y),
            Align2::RIGHT_CENTER,
            h,
            egui::FontId::proportional(12.0),
            t.text_dim,
        );
    }
    resp
}

#[must_use]
#[allow(
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    reason = "one popover drawn top to bottom; the spec is made for the call"
)]
/// The palette popover at `at` (its top left): the title, the twelve hues in 6 by 2 with the current
/// one outlined and a dot on those in use, `No colour`, `Colour children`, `Colour by depth below`
/// with its number, `Clear colour` and `Clear colours below`.
pub fn palette(ctx: &egui::Context, at: Pos2, spec: PaletteSpec<'_>) -> PaletteAct {
    let t = tokens(ctx);
    let mut act = PaletteAct::None;
    #[expect(deprecated, reason = "Area identity must remain stable between frames")]
    let id = egui::Id::new("hier-palette");
    let area = egui::Area::new(id)
        .fixed_pos(at)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::NONE
                .fill(t.panel)
                .stroke(Stroke::new(1.0, t.input_border))
                .corner_radius(6.0)
                .shadow(egui::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: t.panel_darker,
                })
                .inner_margin(egui::Margin {
                    left: 0,
                    right: 0,
                    top: 8,
                    bottom: 4,
                })
                .show(ui, |ui| {
                    ui.set_width(POPOVER_W);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        ui.label(RichText::new("Colour of").color(t.text_dim).size(12.0));
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(spec.title).font(mono(11.0)).color(t.text),
                            )
                            .truncate(),
                        );
                    });
                    ui.add_space(7.0);
                    let (grid, _) = ui.allocate_exact_size(
                        Vec2::new(POPOVER_W, 22.0 * 2.0 + 6.0 + 8.0),
                        Sense::hover(),
                    );
                    for (i, c) in spec.hues.iter().enumerate() {
                        let (col, row) = (i % 6, i / 6);
                        let r = Rect::from_min_size(
                            Pos2::new(
                                grid.left() + 10.0 + col as f32 * 28.0,
                                grid.top() + row as f32 * 28.0,
                            ),
                            Vec2::splat(22.0),
                        );
                        let resp = ui.interact(r, id.with(("hue", i)), Sense::click());
                        ui.painter().rect_filled(r, CornerRadius::same(3), *c);
                        ui.painter().rect_stroke(
                            r,
                            CornerRadius::same(3),
                            Stroke::new(1.0, t.divider),
                            StrokeKind::Inside,
                        );
                        if spec.current == Some(i as u8) {
                            ui.painter().rect_stroke(
                                r.expand(2.0),
                                CornerRadius::same(4),
                                Stroke::new(2.0, t.text_strong),
                                StrokeKind::Inside,
                            );
                        }
                        if spec.used.contains(&(i as u8)) && spec.current != Some(i as u8) {
                            ui.painter().circle_filled(
                                r.right_bottom() - Vec2::splat(5.0),
                                2.0,
                                t.panel_darker,
                            );
                        }
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            act = PaletteAct::Pick(i as u8);
                        }
                    }
                    // No colour, with the hint.
                    let (row, resp) =
                        ui.allocate_exact_size(Vec2::new(POPOVER_W - 2.0, 24.0), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(row, 0.0, t.hover);
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    let none = Rect::from_center_size(
                        Pos2::new(row.left() + 10.0 + 11.0, row.center().y),
                        Vec2::splat(22.0),
                    );
                    dashed_rect(ui, none, Stroke::new(1.0, t.button_border));
                    sc_craft_adapter::icons::paint(
                        ui,
                        "x",
                        Rect::from_center_size(none.center(), Vec2::splat(12.0)),
                        t.text_dim,
                    );
                    ui.painter().text(
                        Pos2::new(none.right() + 8.0, row.center().y),
                        Align2::LEFT_CENTER,
                        "No colour",
                        egui::FontId::proportional(12.0),
                        t.text_dim,
                    );
                    ui.painter().text(
                        Pos2::new(row.right() - 10.0, row.center().y),
                        Align2::RIGHT_CENTER,
                        "dot: in use",
                        egui::FontId::proportional(11.0),
                        t.text_dim,
                    );
                    if resp.clicked() {
                        act = PaletteAct::Clear;
                    }
                    rule(ui, &t);
                    let kids = if spec.children == 1 {
                        "1 module".to_owned()
                    } else {
                        format!("{} modules", spec.children)
                    };
                    if item(ui, "Colour children", Some(&kids)).clicked() && spec.children > 0 {
                        act = PaletteAct::Children;
                    }
                    // Colour by depth below, with its number field.
                    let (row, resp) =
                        ui.allocate_exact_size(Vec2::new(POPOVER_W - 2.0, 24.0), Sense::hover());
                    let field = Rect::from_center_size(
                        Pos2::new(row.right() - 10.0 - 14.0, row.center().y),
                        Vec2::new(28.0, 18.0),
                    );
                    let on_label = resp.hovered()
                        && !field.contains(ui.input(|i| i.pointer.hover_pos()).unwrap_or_default());
                    if on_label {
                        ui.painter().rect_filled(row, 0.0, t.hover);
                    }
                    ui.painter().text(
                        Pos2::new(row.left() + 10.0, row.center().y),
                        Align2::LEFT_CENTER,
                        "Colour by depth below",
                        egui::FontId::proportional(12.0),
                        t.text,
                    );
                    let label_click = ui.interact(
                        Rect::from_min_max(row.min, Pos2::new(field.left() - 2.0, row.max.y)),
                        id.with("depth-go"),
                        Sense::click(),
                    );
                    if label_click.clicked() {
                        act = PaletteAct::DepthBelow;
                    }
                    ui.painter().rect(
                        field,
                        CornerRadius::same(4),
                        t.input,
                        Stroke::new(1.0, t.input_border),
                        StrokeKind::Inside,
                    );
                    let mut ui_f = ui.new_child(
                        egui::UiBuilder::new().max_rect(field.shrink2(Vec2::new(3.0, 0.0))),
                    );
                    let edit = egui::TextEdit::singleline(spec.depth)
                        .font(mono(11.0))
                        .frame(egui::Frame::NONE)
                        .align(egui::Align2::CENTER_CENTER)
                        .desired_width(22.0);
                    let er = ui_f.add(edit);
                    if er.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        act = PaletteAct::DepthBelow;
                    }
                    rule(ui, &t);
                    if item(ui, "Clear colour", None).clicked() {
                        act = PaletteAct::Clear;
                    }
                    if item(ui, "Clear colours below", None).clicked() {
                        act = PaletteAct::ClearBelow;
                    }
                });
        });
    let outside = ctx.input(|i| i.pointer.any_pressed())
        && ctx
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|p| !area.response.rect.contains(p));
    if act == PaletteAct::None && (outside || ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
        act = PaletteAct::Close;
    }
    act
}

fn rule(ui: &mut Ui, t: &sc_craft_adapter::theme::Tokens) {
    ui.add_space(4.0);
    let y = ui.cursor().top();
    ui.painter()
        .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, t.divider));
    ui.add_space(5.0);
}

/// One row of the legend over the canvas.
pub struct LegendRow {
    /// The hue, or none for the cells of the top.
    pub colour: Option<Color32>,
    /// The name.
    pub label: String,
    /// The value: a share or a cell count.
    pub value: String,
}

/// The size of a legend of `rows` rows.
#[must_use]
pub fn legend_size(rows: usize) -> Vec2 {
    Vec2::new(300.0, 7.0 + 18.0 + rows as f32 * 17.0 + 8.0)
}

/// The legend of the hierarchy colours: the title with the subtitle at the right, a row per
/// colour (swatch, name, value) on an opaque plate of `back`, placed by the HUD flow at the right
/// edge: at the bottom, or at the top with `top`.
#[allow(
    clippy::too_many_arguments,
    reason = "a legend is its texts, rows and inks"
)]
pub fn legend(
    painter: &egui::Painter,
    flow: &mut super::hud::Flow,
    title: &str,
    subtitle: &str,
    rows: &[LegendRow],
    ink: Color32,
    dim: Color32,
    back: Color32,
    line: Color32,
    top: bool,
) -> Rect {
    let plate = flow.place_right(legend_size(rows.len()), top);
    painter.rect(
        plate,
        CornerRadius::same(4),
        back,
        Stroke::new(1.0, line),
        StrokeKind::Inside,
    );
    let (x0, x1) = (plate.left() + 10.0, plate.right() - 10.0);
    let mut y = plate.top() + 7.0 + 9.0;
    painter.text(
        Pos2::new(x0, y),
        Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(12.0),
        ink,
    );
    painter.text(
        Pos2::new(x1, y),
        Align2::RIGHT_CENTER,
        subtitle,
        egui::FontId::proportional(12.0),
        dim,
    );
    y += 9.0 + 8.0;
    for r in rows {
        let sw = Rect::from_center_size(Pos2::new(x0 + 5.0, y), Vec2::splat(10.0));
        match r.colour {
            Some(c) => {
                painter.rect_filled(sw, CornerRadius::same(2), c.gamma_multiply(0.42));
                painter.rect_stroke(
                    sw,
                    CornerRadius::same(2),
                    Stroke::new(1.0, c),
                    StrokeKind::Inside,
                );
            }
            None => {
                painter.rect_stroke(
                    sw,
                    CornerRadius::same(2),
                    Stroke::new(1.0, dim),
                    StrokeKind::Inside,
                );
            }
        }
        painter.text(
            Pos2::new(x0 + 16.0, y),
            Align2::LEFT_CENTER,
            &r.label,
            mono(11.0),
            ink,
        );
        painter.text(
            Pos2::new(x1, y),
            Align2::RIGHT_CENTER,
            &r.value,
            mono(11.0),
            dim,
        );
        y += 17.0;
    }
    plate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_has_one_decimal_below_ten() {
        assert_eq!(share_text(1.4), "1.4");
        assert_eq!(share_text(23.6), "24");
        assert_eq!(share_text(0.0), "0.0");
    }

    #[test]
    fn a_legend_is_as_high_as_its_rows() {
        let a = legend_size(2).y;
        let b = legend_size(5).y;
        assert!((b - a - 3.0 * 17.0).abs() < 1e-6);
    }
}
