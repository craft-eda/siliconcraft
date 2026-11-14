//! The widget and overlay kit of the workstation: the parts every view is composed from (the
//! mock-up kit `components.html` is the spec). A view composes these and never restyles them.
//!
//! - `motion`: the two durations, the two easings, reduced motion and the one camera tween.
//! - `analysis`: the state model of timing, clock tree and design rule check.
//! - `chip`: the state chip and the panel header.
//! - `status_bar`: the status bar with its fixed slots.
//! - `controls`: switch, segmented control, swatch, legend chip, tooltip.
//! - `field`: the one text field (every text field of the app is it).
//! - `highlight`: text with the characters of a match marked.
//! - `hud`: the layout of the HUD over the canvas, the legend of a scale and the scale bar.
//! - `axis`: round steps, ticks and the text of a time.
//! - `bars`: the bar list (a label, a bar and a value per row) and the profile bar.
//! - `chart`: the bar chart of the slack histogram, linear or log.
//! - `timeline`: the launch and capture timeline on one time axis.
//! - `layers`: the parts of the Layers panel (toggles, row grid, slider, filter field, chips).
//! - `pattern`: the pattern swatch of a layer.
//! - `table`: tables on `egui_extras::TableBuilder`.
//! - `tree`: the parts of the hierarchy browser (guides, colour slot, share bar, pager, palette, legend).
//! - `overlay`: the canvas overlay primitives, each with one style of `view_style`.
//!
//! Colours come from the chrome tokens of the docking adapter (`install`) and from the tokens of
//! `view_style`; the kit holds no colour literal.

pub mod analysis;
pub mod axis;
pub mod bars;
pub mod chart;
pub mod chip;
pub mod controls;
pub mod field;
pub mod highlight;
pub mod hud;
pub mod layers;
pub mod motion;
pub mod overlay;
pub mod pattern;
pub mod status_bar;
pub mod table;
pub mod timeline;
pub mod tree;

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

/// The text colour on the accent (a selected switch or segment): the one of the chrome tokens
/// with the most contrast to the accent, so it holds no colour literal and reads in both themes.
#[must_use]
pub fn on_accent(tok: &Tokens) -> egui::Color32 {
    let normal = crate::view_style::VISION[0].1;
    let contrast = |c: egui::Color32| crate::view_style::seen_contrast(c, tok.accent, normal);
    [tok.text_strong, tok.panel, tok.app_bar]
        .into_iter()
        .fold(tok.text_strong, |best, c| {
            if contrast(c) > contrast(best) {
                c
            } else {
                best
            }
        })
}

/// The font of data: names, numbers, coordinates.
#[must_use]
pub fn mono(size: f32) -> egui::FontId {
    theme::mono(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_on_the_accent_reads_in_both_themes() {
        for brightness in [Brightness::Dark, Brightness::Light] {
            let tok = theme::tokens(brightness);
            let ink = on_accent(&tok);
            let c =
                crate::view_style::seen_contrast(ink, tok.accent, crate::view_style::VISION[0].1);
            assert!(c >= 3.0, "{brightness:?}: {c:.2}");
        }
    }
}
