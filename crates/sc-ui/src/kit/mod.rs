//! The widget and overlay kit of the workstation: the parts every view is composed from (the
//! mock-up kit `components.html` is the spec). A view composes these and never restyles them.
//!
//! - `motion`: the two durations, the two easings, reduced motion and the one camera tween.
//! - `analysis`: the state model of timing, clock tree and design rule check.
//! - `chip`: the state chip and the panel header.
//! - `status_bar`: the status bar with its fixed slots.
//! - `controls`: switch, segmented control, swatch, legend chip, tooltip.
//! - `table`: tables on `egui_extras::TableBuilder`.
//! - `overlay`: the canvas overlay primitives, each with one style of `view_style`.
//!
//! Colours come from the chrome tokens of the docking adapter (`install`) and from the tokens of
//! `view_style`; the kit holds no colour literal.

pub mod analysis;
pub mod chip;
pub mod controls;
pub mod motion;
pub mod overlay;
pub mod status_bar;
pub mod table;

use egui::{Context, Id};
use sc_craft_adapter::theme::{self, Brightness, Tokens};

fn tokens_key() -> Id {
    Id::unique("sc-kit-chrome-tokens")
}

/// Stores the chrome tokens of the active brightness for the widgets of the kit; the shell calls
/// it every frame.
pub fn install(ctx: &Context, tokens: Tokens) {
    ctx.data_mut(|d| d.insert_temp(tokens_key(), tokens));
}

/// The chrome tokens the shell installed; the dark or light set of the theme before it did.
#[must_use]
pub fn tokens(ctx: &Context) -> Tokens {
    ctx.data(|d| d.get_temp::<Tokens>(tokens_key()))
        .unwrap_or_else(|| {
            theme::tokens(if ctx.style_of(ctx.theme()).visuals.dark_mode {
                Brightness::Dark
            } else {
                Brightness::Light
            })
        })
}

/// The font of data: names, numbers, coordinates.
#[must_use]
pub fn mono(size: f32) -> egui::FontId {
    theme::mono(size)
}
