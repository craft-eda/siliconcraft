//! Interface palettes adapted from the pinned Craft theme source.

use std::sync::Arc;

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    Visuals,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Brightness {
    Dark,
    #[default]
    MediumDark,
    MediumLight,
    Light,
}

impl Brightness {
    pub const ALL: [Self; 4] = [Self::Dark, Self::MediumDark, Self::MediumLight, Self::Light];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::MediumDark => "Medium Dark",
            Self::MediumLight => "Medium Light",
            Self::Light => "Light",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Tokens {
    pub dark: bool,
    pub app_bar: Color32,
    pub panel: Color32,
    pub panel_darker: Color32,
    pub input: Color32,
    pub input_border: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_disabled: Color32,
    pub text_strong: Color32,
    pub icon: Color32,
    pub hover: Color32,
    pub tool_active: Color32,
    pub accent: Color32,
    pub row_selected: Color32,
    pub button: Color32,
    pub button_border: Color32,
    pub tab_strip: Color32,
}

#[allow(clippy::cast_possible_truncation)] // The input is an RGB24 literal.
const fn color(value: u32) -> Color32 {
    Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

/// Exact source chrome colors at each brightness; the canvas has its own domain palette.
#[expect(
    clippy::too_many_lines,
    reason = "Four source palettes and their shared accent transformation form one token definition"
)]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Convex interpolation of u8 channels stays within 0..=255.
#[allow(clippy::unreadable_literal, clippy::needless_update)] // Preserve source RGB values verbatim.
#[must_use]
pub fn tokens(brightness: Brightness) -> Tokens {
    let base = Tokens {
        dark: true,
        app_bar: color(0x0b0d12),
        panel: color(0x181b22),
        panel_darker: color(0x13161c),
        input: color(0x0f1116),
        input_border: color(0x2c323e),
        border: color(0x06070a),
        divider: color(0x232832),
        text: color(0xdfe4ec),
        text_dim: color(0x969faf),
        text_disabled: color(0x5a6271),
        text_strong: color(0xffffff),
        icon: color(0xc9d0dc),
        hover: color(0x262b35),
        tool_active: color(0x2f3541),
        accent: color(0xf06a52),
        row_selected: color(0x3a2a2c),
        button: color(0x282d37),
        button_border: color(0x4a5363),
        tab_strip: color(0x0f1116),
    };
    let mut t = match brightness {
        Brightness::Dark => base,
        Brightness::MediumDark => Tokens {
            app_bar: color(0x1b1f27),
            panel: color(0x272c36),
            panel_darker: color(0x21262f),
            input: color(0x1a1e26),
            input_border: color(0x3a414e),
            border: color(0x11141a),
            divider: color(0x323946),
            text: color(0xe4e9f1),
            text_dim: color(0x99a2b2),
            text_disabled: color(0x626b7a),
            icon: color(0xccd3de),
            hover: color(0x353c49),
            tool_active: color(0x3d4553),
            row_selected: color(0x4a3236),
            button: color(0x39404d),
            button_border: color(0x5a6476),
            tab_strip: color(0x1e222a),
            ..base
        },
        Brightness::MediumLight => Tokens {
            dark: false,
            app_bar: color(0xc4cad4),
            panel: color(0xd3d8e0),
            panel_darker: color(0xc9cfd8),
            input: color(0xe9ecf1),
            input_border: color(0x9aa2b0),
            border: color(0xa9b0bc),
            divider: color(0xbcc3ce),
            text: color(0x1b1f27),
            text_dim: color(0x4a5160),
            text_disabled: color(0x7d8594),
            text_strong: color(0x000000),
            icon: color(0x272c36),
            hover: color(0xc5ccd6),
            tool_active: color(0xb6bec9),
            accent: color(0xd9472f),
            row_selected: color(0xe7c4bd),
            button: color(0xc9d0da),
            button_border: color(0x8a93a2),
            tab_strip: color(0xc4cad4),
            ..base
        },
        Brightness::Light => Tokens {
            dark: false,
            app_bar: color(0xe6e9ee),
            panel: color(0xf3f5f8),
            panel_darker: color(0xe9ecf1),
            input: color(0xffffff),
            input_border: color(0xc3c9d3),
            border: color(0xd0d5dd),
            divider: color(0xdde1e8),
            text: color(0x1b1f27),
            text_dim: color(0x58606e),
            text_disabled: color(0x9aa1ad),
            text_strong: color(0x000000),
            icon: color(0x2a303b),
            hover: color(0xe3e7ed),
            tool_active: color(0xd5dbe3),
            accent: color(0xd9472f),
            row_selected: color(0xf8d9d2),
            button: color(0xe3e7ed),
            button_border: color(0xa4abb8),
            tab_strip: color(0xe6e9ee),
            ..base
        },
    };
    // Release Modern scheme: selected tools and rows tint the panel toward the accent.
    let tint = |amount: f32| {
        let mix =
            |p: u8, a: u8| (f32::from(p) + (f32::from(a) - f32::from(p)) * amount).round() as u8;
        Color32::from_rgb(
            mix(t.panel.r(), t.accent.r()),
            mix(t.panel.g(), t.accent.g()),
            mix(t.panel.b(), t.accent.b()),
        )
    };
    t.tool_active = tint(if t.dark { 0.3 } else { 0.24 });
    t.row_selected = tint(if t.dark { 0.24 } else { 0.2 });
    t
}

pub const FONT_UI: &str = "ui";
pub const FONT_UI_SEMIBOLD: &str = "ui-semibold";
pub const FONT_MONO: &str = "mono";

#[must_use]
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_UI_SEMIBOLD.into()))
}
#[must_use]
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_MONO.into()))
}

fn font_definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "Inter".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "Inter-SemiBold".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-SemiBold.ttf"
        ))),
    );
    fonts.font_data.insert(
        "JetBrainsMono".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/JetBrainsMono-Regular.ttf"
        ))),
    );
    let proportional = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let monospace = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    let mut ui = vec!["Inter".into()];
    ui.extend(proportional.clone());
    let mut semi = vec!["Inter-SemiBold".into()];
    semi.extend(proportional);
    let mut mono = vec!["JetBrainsMono".into()];
    mono.extend(monospace);
    fonts.families.insert(FontFamily::Proportional, ui.clone());
    fonts.families.insert(FontFamily::Monospace, mono.clone());
    fonts.families.insert(FontFamily::Name(FONT_UI.into()), ui);
    fonts
        .families
        .insert(FontFamily::Name(FONT_UI_SEMIBOLD.into()), semi);
    fonts
        .families
        .insert(FontFamily::Name(FONT_MONO.into()), mono);
    fonts
}

pub fn install_fonts(ctx: &egui::Context) {
    ctx.set_fonts(font_definitions());
}

/// Select the saved light or dark style and apply source colors and spacing.
pub fn apply(ctx: &egui::Context, brightness: Brightness) {
    let t = tokens(brightness);
    ctx.set_theme(if t.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let mut visuals = if t.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.panel_fill = t.panel;
    visuals.window_fill = t.panel;
    visuals.extreme_bg_color = t.input;
    visuals.faint_bg_color = t.panel_darker;
    visuals.window_stroke = Stroke::new(1.0, t.border);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.selection.bg_fill = t.accent.gamma_multiply(0.55);
    visuals.selection.stroke = Stroke::new(1.0, t.accent);
    visuals.hyperlink_color = t.accent;
    visuals.override_text_color = Some(t.text);
    craft_ui::theme::WidgetPalette {
        noninteractive: t.panel,
        inactive: t.button,
        hovered: t.hover,
        active: t.tool_active,
        open: t.hover,
    }
    .apply_to(
        &mut visuals.widgets,
        CornerRadius::same(4),
        Stroke::new(1.0, t.text),
    );
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.divider);
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, t.input_border);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, t.accent);
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(6.0, 5.0);
        style.spacing.button_padding = egui::vec2(6.0, 2.0);
        style.spacing.interact_size = egui::vec2(24.0, 24.0);
        style.spacing.menu_margin = egui::Margin::same(6);
        style.spacing.slider_width = 120.0;
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Body, FontId::proportional(13.0)),
            (TextStyle::Button, FontId::proportional(13.0)),
            (TextStyle::Heading, semibold(15.0)),
            (TextStyle::Monospace, mono(11.5)),
        ]
        .into();
        style.animation_time = 0.08;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_tools_use_release_coral_tint() {
        let t = tokens(Brightness::MediumDark);
        assert_eq!(t.tool_active, Color32::from_rgb(99, 63, 62));
        assert_eq!(t.row_selected, Color32::from_rgb(87, 59, 61));
    }

    #[test]
    fn plain_monospace_text_uses_the_embedded_face() {
        let fonts = font_definitions();
        let family = fonts
            .families
            .get(&FontFamily::Monospace)
            .expect("monospace family");
        assert_eq!(family.first().map(String::as_str), Some("JetBrainsMono"));
        let named = fonts
            .families
            .get(&FontFamily::Name(FONT_MONO.into()))
            .expect("named mono family");
        assert_eq!(named.first().map(String::as_str), Some("JetBrainsMono"));
    }

    #[test]
    fn saved_brightness_replaces_egui_light_preference() {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::Theme::Light);
        apply(&ctx, Brightness::MediumDark);
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert_eq!(
            ctx.style_of(ctx.theme()).visuals.widgets.inactive.bg_fill,
            tokens(Brightness::MediumDark).button
        );
    }
}
