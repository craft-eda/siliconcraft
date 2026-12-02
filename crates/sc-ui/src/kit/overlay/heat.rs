//! The heat map primitive: cells of a raster of bins in one hue, as strong as their value over a
//! largest value, with a legend. The bins of the rule check layer (markers per bin) and the
//! route map (use, overflow or demand per `GCell`) are drawn through it: the GPU takes one
//! instance per cell (`tiles::gpu::bin_instance`) and the shader one alpha ramp (`vs_drc`), and
//! the legend, the hue and the text of a value come from here.

use egui::{Color32, Painter, Ui};

use sc_tiles::heat::HeatMode;

use crate::kit::hud::{Flow, scale_legend};
use crate::view_style::OverlayStyle;

/// The alpha of a cell of value 0 (the shader has the same number).
pub const BASE_ALPHA: f32 = 0.08;
/// The alpha a cell gains from its value, up to the largest one (the shader has the same number).
pub const SPAN_ALPHA: f32 = 0.85;

/// What a route map tile is drawn as: a mode and the routing layers summed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HeatView {
    /// What the value of a cell is.
    pub mode: HeatMode,
    /// The layers summed: a bit for each (`sc_tiles::heat::ALL_LAYERS` is every layer).
    pub mask: u64,
}

impl Default for HeatView {
    fn default() -> Self {
        HeatView {
            mode: HeatMode::Use,
            mask: sc_tiles::heat::ALL_LAYERS,
        }
    }
}

/// The alpha of a cell of `value` when `max` is the largest: the same ramp as the shader.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "an alpha"
)]
pub fn alpha(value: u64, max: u64) -> f32 {
    let t = if max == 0 {
        0.0
    } else {
        (value as f64 / max as f64).min(1.0)
    };
    BASE_ALPHA + t as f32 * SPAN_ALPHA
}

/// The three stops of the legend ramp of hue `hue`: faint, middle and full.
#[must_use]
pub fn stops(hue: Color32) -> [Color32; 3] {
    [hue.gamma_multiply(0.1), hue.gamma_multiply(0.55), hue]
}

/// The hue of a heat map: the alert hue for the markers of the rule check (`None`), the use hue
/// of the series for the use and the demand of the route map and the overflow hue for its
/// overflow.
#[must_use]
pub fn hue(style: &OverlayStyle, mode: Option<HeatMode>) -> Color32 {
    match mode {
        Some(HeatMode::Use | HeatMode::Demand) => style.series.heat[0],
        Some(HeatMode::Overflow) => style.series.heat[1],
        None => style.alert,
    }
}

/// The legend of a heat map in `flow`: `title`, the value of the faintest cell, the ramp in
/// `hue` and the largest value.
pub fn legend(
    ui: &Ui,
    painter: &Painter,
    flow: &mut Flow,
    title: &str,
    (lo, hi): (&str, &str),
    hue: Color32,
    back: Color32,
) {
    let tok = crate::kit::tokens(ui.ctx());
    let _ = scale_legend(
        painter,
        flow,
        title,
        lo,
        hi,
        "",
        &stops(hue),
        tok.text,
        tok.text_dim,
        back,
    );
}

/// The text of a value of `mode`: a use as a percentage, a length in DBU as microns.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "a value for display"
)]
pub fn value_text(mode: HeatMode, value: u64, dbu_per_um: f64) -> String {
    match mode {
        HeatMode::Use => format!("{}%", value / 10),
        HeatMode::Overflow | HeatMode::Demand => {
            let um = value as f64 / dbu_per_um.max(1.0);
            if um >= 100.0 {
                format!("{} µm", crate::kit::axis::group(um.round() as u64))
            } else {
                format!("{um:.1} µm")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_alpha_ramps_from_the_base_to_one_and_holds_above_the_largest_value() {
        assert!((alpha(0, 10) - BASE_ALPHA).abs() < 1e-6);
        assert!((alpha(10, 10) - (BASE_ALPHA + SPAN_ALPHA)).abs() < 1e-6);
        assert!((alpha(20, 10) - alpha(10, 10)).abs() < 1e-6);
        assert!((alpha(5, 0) - BASE_ALPHA).abs() < 1e-6, "no largest value");
        assert!(alpha(3, 10) < alpha(4, 10));
    }

    /// The shader ramp is the one of this file: a change of one without the other fails.
    #[test]
    fn the_shader_draws_the_ramp_of_this_file() {
        let shader = include_str!("../../tiles/shader.wgsl");
        let ramp = format!("{BASE_ALPHA:.2} + min(1.0, f32(ids.y) / u.boost) * {SPAN_ALPHA:.2}");
        assert!(shader.contains(&ramp), "the bin ramp of vs_drc: {ramp}");
    }

    #[test]
    fn values_read_as_percent_and_microns() {
        assert_eq!(value_text(HeatMode::Use, 1250, 1000.0), "125%");
        assert_eq!(value_text(HeatMode::Overflow, 2500, 1000.0), "2.5 µm");
        assert!(value_text(HeatMode::Demand, 250_000, 1000.0).ends_with(" µm"));
    }
}
