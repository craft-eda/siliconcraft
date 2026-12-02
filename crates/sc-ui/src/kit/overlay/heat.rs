//! The heat map primitive: cells of a raster of bins with a legend. The bins of the rule check
//! layer (markers per bin) and the route map (use, overflow or demand per `GCell`) are drawn
//! through it: the GPU takes one instance per cell (`tiles::gpu::bin_instance`) and the shader
//! one colour rule of three (`vs_drc`: [`BinScale`]), and the legend, the hues and the text of a
//! value come from here.
//!
//! - The rule check is one hue, as strong as the count over the largest, with a gap between bins.
//! - The overflow and the demand of the route map are one hue from transparent at 0 to strong at
//!   the largest value, the cells abutting.
//! - The use of the route map is diverging with its neutral point at full use ([`USE_MID`]): a
//!   light cool hue that fades to transparent toward 0 below it, a warm hue that grows strong
//!   toward twice the capacity above it, the cells abutting.

use egui::{Color32, Painter, Ui};

use sc_tiles::heat::HeatMode;

use crate::kit::hud::{Flow, scale_legend};
use crate::tiles::gpu::BinScale;
use crate::view_style::OverlayStyle;

/// The alpha of a cell of value 0 (the shader has the same number).
pub const BASE_ALPHA: f32 = 0.08;
/// The alpha a cell gains from its value, up to the largest one (the shader has the same number).
pub const SPAN_ALPHA: f32 = 0.85;

/// The alpha of a cell of a sequential scale at its largest value (the shader has the same
/// number).
pub const SEQ_ALPHA: f32 = 0.90;
/// The alpha of the cool hue at the midpoint of the diverging scale (the shader has the same
/// number).
pub const COOL_ALPHA: f32 = 0.35;
/// The alpha of the warm hue at the midpoint (the shader has the same number).
pub const WARM_BASE_ALPHA: f32 = 0.55;
/// The alpha the warm hue gains up to twice the midpoint (the shader has the same number).
pub const WARM_SPAN_ALPHA: f32 = 0.40;
/// The use at which the diverging scale turns, in thousandths: the demand equals the capacity.
pub const USE_MID: u32 = 1000;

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

/// The colour rule of a heat map of `mode` in the route map: the use is diverging at
/// [`USE_MID`], the others sequential.
#[must_use]
pub fn scale_of(mode: HeatMode) -> BinScale {
    match mode {
        HeatMode::Use => BinScale::Diverging(USE_MID),
        HeatMode::Overflow | HeatMode::Demand => BinScale::Sequential,
    }
}

/// The hue and the alpha of a cell of the diverging scale: the cool hue (`false`) below `mid`, the
/// warm one (`true`) from it; the same rule as the shader.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "an alpha")]
pub fn diverging(value: u64, mid: u32) -> (bool, f32) {
    let (v, m) = (value as f32, mid.max(1) as f32);
    if v < m {
        (false, COOL_ALPHA * v / m)
    } else {
        (
            true,
            WARM_BASE_ALPHA + WARM_SPAN_ALPHA * ((v - m) / m).min(1.0),
        )
    }
}

/// `hue` at `alpha` over `back`, opaque: how the legend shows a step of a scale.
#[must_use]
pub fn over_back(hue: Color32, alpha: f32, back: Color32) -> Color32 {
    let mix = |h: u8, b: u8| {
        let v = f32::from(b) + (f32::from(h) - f32::from(b)) * alpha.clamp(0.0, 1.0);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped"
        )]
        {
            v.round().clamp(0.0, 255.0) as u8
        }
    };
    Color32::from_rgb(
        mix(hue.r(), back.r()),
        mix(hue.g(), back.g()),
        mix(hue.b(), back.b()),
    )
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

/// The legend of a diverging heat map in `flow`: `title`, the value at 0, the cool ramp up to the
/// labelled midpoint, the warm ramp and the value that is strongest.
pub fn legend_diverging(
    ui: &Ui,
    painter: &Painter,
    flow: &mut Flow,
    title: &str,
    (lo, mid, hi): (&str, &str, &str),
    (cool, warm): (Color32, Color32),
    back: Color32,
) {
    let tok = crate::kit::tokens(ui.ctx());
    let step = |hue: Color32, a: f32| over_back(hue, a, back);
    let _ = scale_legend(
        painter,
        flow,
        title,
        lo,
        hi,
        "",
        &[
            step(cool, 0.0),
            step(cool, COOL_ALPHA / 2.0),
            step(cool, COOL_ALPHA),
        ],
        tok.text,
        tok.text_dim,
        back,
        Some((
            mid,
            &[
                step(warm, WARM_BASE_ALPHA),
                step(warm, WARM_BASE_ALPHA + WARM_SPAN_ALPHA / 2.0),
                step(warm, WARM_BASE_ALPHA + WARM_SPAN_ALPHA),
            ],
        )),
    );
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
        None,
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

    /// The shader draws the two scales of the route map as this file: a change of one without the
    /// other fails.
    #[test]
    fn the_shader_draws_the_scales_of_this_file() {
        let shader = include_str!("../../tiles/shader.wgsl");
        for rule in [
            format!("{SEQ_ALPHA:.2} * min(1.0, v / u.boost)"),
            format!("{COOL_ALPHA:.2} * v / u.phase.x"),
            format!(
                "{WARM_BASE_ALPHA:.2} + {WARM_SPAN_ALPHA:.2} * min(1.0, (v - u.phase.x) / u.phase.x)"
            ),
        ] {
            assert!(
                shader.contains(&rule),
                "the route map scale of vs_drc: {rule}"
            );
        }
    }

    /// The use turns at full use: cool and fading to nothing below it, warm and stronger above.
    #[test]
    fn the_use_scale_turns_at_full_use() {
        assert_eq!(
            value_text(HeatMode::Use, u64::from(USE_MID), 1000.0),
            "100%"
        );
        assert_eq!(diverging(0, USE_MID), (false, 0.0));
        let (cool, below) = diverging(999, USE_MID);
        assert!(!cool && below < COOL_ALPHA && below > 0.3);
        let (warm, at) = diverging(1000, USE_MID);
        assert!(warm && (at - WARM_BASE_ALPHA).abs() < 1e-6);
        let (_, mid) = diverging(1500, USE_MID);
        let (_, top) = diverging(2000, USE_MID);
        assert!(at < mid && mid < top);
        assert!((top - WARM_BASE_ALPHA - WARM_SPAN_ALPHA).abs() < 1e-6);
        // Beyond twice the capacity it holds.
        assert!((diverging(5000, USE_MID).1 - top).abs() < 1e-6);
        assert_eq!(scale_of(HeatMode::Use), BinScale::Diverging(USE_MID));
        assert_eq!(scale_of(HeatMode::Overflow), BinScale::Sequential);
        assert_eq!(scale_of(HeatMode::Demand), BinScale::Sequential);
        assert_eq!(sc_tiles::heat::USE_CAP_PERMILLE, 2 * u64::from(USE_MID));
    }

    /// The legend of the use has the scale from 0 to twice the capacity with the midpoint
    /// labelled between two ramps: the cool one ends and the warm one starts at it.
    #[test]
    fn the_use_legend_labels_its_midpoint_between_two_ramps() {
        fn collect(s: &egui::Shape, texts: &mut Vec<String>, fills: &mut Vec<Color32>) {
            match s {
                egui::Shape::Text(t) => texts.push(t.galley.job.text.clone()),
                egui::Shape::Rect(r) => fills.push(r.fill),
                egui::Shape::Vec(v) => v.iter().for_each(|x| collect(x, texts, fills)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        crate::kit::install(
            &ctx,
            sc_craft_adapter::theme::tokens(sc_craft_adapter::theme::Brightness::Dark),
        );
        let style = crate::view_style::overlay_tokens(true);
        let back = Color32::from_rgb(13, 18, 24);
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut flow = Flow::new(ui.max_rect());
            legend_diverging(
                ui,
                ui.painter(),
                &mut flow,
                "Route use",
                ("0%", "100%", "200%"),
                (style.heat[0], style.heat[1]),
                back,
            );
        });
        let (mut texts, mut fills) = (Vec::new(), Vec::new());
        let mut out = out;
        out.textures_delta.clear();
        for s in &out.shapes {
            collect(&s.shape, &mut texts, &mut fills);
        }
        let at = |t: &str| texts.iter().position(|x| x == t);
        let (lo, mid, hi) = (at("0%"), at("100%"), at("200%"));
        assert!(lo < mid && mid < hi && lo.is_some(), "{texts:?}");
        // The plate and 40 ramp steps: the 20th is the end of the cool ramp, the 21st the start
        // of the warm one.
        let steps: Vec<Color32> = fills.iter().rev().take(40).rev().copied().collect();
        assert_eq!(steps.len(), 40, "{fills:?}");
        assert_ne!(steps[19], steps[20], "the scale turns at the midpoint");
        let warm = |c: Color32| i32::from(c.r()) > i32::from(c.b());
        assert!(
            !warm(steps[19]) && warm(steps[20]),
            "{:?} {:?}",
            steps[19],
            steps[20]
        );
    }

    #[test]
    fn values_read_as_percent_and_microns() {
        assert_eq!(value_text(HeatMode::Use, 1250, 1000.0), "125%");
        assert_eq!(value_text(HeatMode::Overflow, 2500, 1000.0), "2.5 µm");
        assert!(value_text(HeatMode::Demand, 250_000, 1000.0).ends_with(" µm"));
    }
}
