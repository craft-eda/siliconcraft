//! Shared Craft window-frame choice and titlebar behavior for the native shell.

use std::sync::OnceLock;

use craft_window::{Button, Choice, Frame, Prefix};
use egui::{Color32, Rect, Sense, Ui, ViewportBuilder, ViewportCommand};

use crate::{
    icons,
    theme::{self, Brightness},
};

const CAPTION_WIDTH: f32 = 36.0;
const CAPTION_OFFSETS: [f32; 4] = [0.0, 36.0, 72.0, 108.0];

fn choice() -> &'static Choice {
    static CHOICE: OnceLock<Choice> = OnceLock::new();
    CHOICE.get_or_init(|| Choice::probe(Prefix::new("SILICONCRAFT")))
}

#[must_use]
pub fn decorate(builder: ViewportBuilder) -> ViewportBuilder {
    craft_window::decorate(builder, choice().frame())
}

#[must_use]
pub fn owns_titlebar() -> bool {
    cfg!(target_os = "macos") || matches!(choice().frame(), Frame::App(_))
}

/// Leave room for macOS traffic lights or Craft's app-drawn caption buttons.
#[must_use]
pub fn bar_insets() -> (i8, i8) {
    if cfg!(target_os = "macos") {
        return (78, 14);
    }
    let Some(layout) = choice().frame().layout() else {
        return (8, 14);
    };
    let slots = [0_i8, 36, 72, 108];
    (
        8 + slots[layout.left.len().min(3)],
        14 + slots[layout.right.len().min(3)],
    )
}

/// Make empty bar space drag the window and honor the desktop's double-click action.
pub fn empty_area(ui: &mut Ui) {
    if owns_titlebar() {
        let rect = ui.max_rect();
        craft_window::title_bar::empty_area(ui, rect);
    }
}

/// Keep `AppKit` from dragging the window when a control or flyout owns the pointer.
#[cfg(target_os = "macos")]
pub fn sync_movable(ctx: &egui::Context, applied: &mut Option<bool>) {
    craft_window::title_bar::sync_movable(ctx, applied);
}

#[cfg(not(target_os = "macos"))]
pub fn sync_movable(_ctx: &egui::Context, _applied: &mut Option<bool>) {}

/// Draw the desktop's requested buttons only when Craft selected an app-drawn frame.
pub fn caption_buttons(ui: &mut Ui, bar: Rect, brightness: Brightness) {
    let Some(layout) = choice().frame().layout() else {
        return;
    };
    for (index, button) in layout.left.iter().copied().enumerate() {
        let x = bar.left() + CAPTION_OFFSETS[(layout.left.len() - index - 1).min(3)];
        caption_button(
            ui,
            Rect::from_min_size(
                egui::pos2(x, bar.top()),
                egui::vec2(CAPTION_WIDTH, bar.height() - 1.0),
            ),
            button,
            "left",
            brightness,
        );
    }
    for (index, button) in layout.right.iter().copied().enumerate() {
        let x = bar.right() - CAPTION_OFFSETS[(layout.right.len() - index).min(3)];
        caption_button(
            ui,
            Rect::from_min_size(
                egui::pos2(x, bar.top()),
                egui::vec2(CAPTION_WIDTH, bar.height() - 1.0),
            ),
            button,
            "right",
            brightness,
        );
    }
}

fn caption_button(
    ui: &mut Ui,
    rect: Rect,
    button: Button,
    side: &'static str,
    brightness: Brightness,
) {
    let t = theme::tokens(brightness);
    let (name, icon) = match button {
        Button::Minimize => ("Minimize", "minus"),
        Button::Maximize => ("Maximize or restore", "maximize-2"),
        Button::Close => ("Close", "x"),
    };
    let response = ui.interact(
        rect,
        egui::Id::unique(("caption", side, name)),
        Sense::click(),
    );
    let close_hover = button == Button::Close && response.hovered();
    let fill = if close_hover {
        Color32::from_rgb(196, 43, 28)
    } else if response.hovered() {
        t.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 0.0, fill);
    let icon_rect = Rect::from_center_size(rect.center(), egui::vec2(14.0, 14.0));
    icons::paint(
        ui,
        icon,
        icon_rect,
        if close_hover { Color32::WHITE } else { t.icon },
    );
    if response.on_hover_text(name).clicked() {
        let command = match button {
            Button::Minimize => ViewportCommand::Minimized(true),
            Button::Maximize => ViewportCommand::Maximized(
                !ui.input(|input| input.viewport().maximized.unwrap_or(false)),
            ),
            Button::Close => ViewportCommand::Close,
        };
        ui.ctx().send_viewport_cmd(command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_decoration_follows_shared_frame_choice() {
        let viewport = decorate(ViewportBuilder::default());
        assert_eq!(viewport.decorations, Some(choice().frame().decorations()));
    }
}
