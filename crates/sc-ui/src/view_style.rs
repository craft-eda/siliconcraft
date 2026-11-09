//! Canvas tokens. Layer identity and source geometry do not depend on these values.
use egui::{Color32, Context};
use palette::{Oklch, Srgb, convert::FromColorUnclamped};
use sc_render::{FillPattern, GeometryStyle, RenderStyle};
use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

/// One layer of a technology catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TechnologyLayer {
    pub id: u32,
    pub name: String,
    pub kind: TechnologyLayerKind,
    pub direction: Option<RoutingDirection>,
    /// Position in the complete technology catalog, independent of visibility.
    pub stack_order: u32,
    /// A lower routing layer established by consistent via definitions.
    pub lower_routing_layer: Option<u32>,
    pub content: LayerContent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TechnologyLayerKind {
    Routing,
    Cut,
    Masterslice,
    Overlap,
    Implant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutingDirection {
    Horizontal,
    Vertical,
    Diag45,
    Diag135,
}

/// Source availability, not visibility or a promise of placed instances.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerContent {
    Unknown,
    SourceGeometry,
    NoSourceGeometry,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum LayerScheme {
    #[default]
    Generated,
    Classic,
}

#[must_use]
pub fn selected_scheme(ctx: &Context) -> LayerScheme {
    ctx.data(|data| data.get_temp(egui::Id::unique("layer-scheme")))
        .unwrap_or_default()
}

pub fn scheme_selector(ui: &mut egui::Ui) {
    let mut scheme = selected_scheme(ui.ctx());
    ui.horizontal(|ui| {
        ui.label("Colours");
        ui.selectable_value(&mut scheme, LayerScheme::Generated, "Generated");
        ui.selectable_value(&mut scheme, LayerScheme::Classic, "Classic");
    });
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::unique("layer-scheme"), scheme));
}

/// Bounded native review surface. Catalog semantics come from the supplied kit;
/// the rectangles are explicitly illustrative and are never requested as tiles.
pub fn preview(ui: &mut egui::Ui, catalog: &[TechnologyLayer], scheme: LayerScheme) {
    let style = resolve(catalog, ui.visuals().dark_mode, scheme);
    ui.label("Illustrative layer geometry. Source catalog; rectangles are not a cell layout.");
    let width = ui.available_width().max(200.0);
    let (canvas, _) = ui.allocate_exact_size(egui::vec2(width, 420.0), egui::Sense::hover());
    let painter = ui.painter_at(canvas);
    painter.rect_filled(canvas, 0.0, style.background);
    let viewport = sc_render::Viewport::default();
    let mut layers: Vec<_> = catalog.iter().collect();
    layers.sort_by_key(|layer| (layer.stack_order, layer.id));
    preview_stack(&painter, &viewport, canvas, &style, &layers);
    preview_overlap(&painter, &viewport, canvas, &style, &layers);
    preview_cuts_overview(&painter, &viewport, canvas, &style, &layers);
}

fn preview_stack(
    painter: &egui::Painter,
    viewport: &sc_render::Viewport,
    canvas: egui::Rect,
    style: &RenderStyle,
    layers: &[&TechnologyLayer],
) {
    let count = u16::try_from(layers.len().min(32)).unwrap_or(32);
    let column = (canvas.width() - 24.0) / f32::from(count.max(1));
    for (layer, index) in layers.iter().take(usize::from(count)).zip(0_u16..) {
        let x = canvas.left() + 12.0 + f32::from(index) * column;
        let rect = egui::Rect::from_min_size(
            egui::pos2(x, canvas.top() + 36.0),
            egui::vec2((column - 3.0).max(3.0), 100.0),
        );
        sc_render::paint_geometry(painter, viewport, rect, style.technology(layer.id));
        painter.text(
            egui::pos2(
                x,
                canvas.top()
                    + if column < 40.0 {
                        5.0 + f32::from(index % 2) * 14.0
                    } else {
                        12.0
                    },
            ),
            egui::Align2::LEFT_TOP,
            &layer.name,
            egui::FontId::proportional(10.0),
            style.object(sc_render::ObjectRole::Text).stroke.color,
        );
    }
}

fn preview_overlap(
    painter: &egui::Painter,
    viewport: &sc_render::Viewport,
    canvas: egui::Rect,
    style: &RenderStyle,
    layers: &[&TechnologyLayer],
) {
    painter.text(
        egui::pos2(canvas.left() + 12.0, canvas.top() + 155.0),
        egui::Align2::LEFT_TOP,
        "Overlap, pin access, routing restriction, cut array and selection",
        egui::FontId::proportional(12.0),
        style.object(sc_render::ObjectRole::Text).stroke.color,
    );
    for (layer, index) in layers
        .iter()
        .filter(|layer| layer.kind == TechnologyLayerKind::Routing)
        .zip(0..4_u16)
    {
        let offset = f32::from(index) * 25.0;
        let rect = egui::Rect::from_min_size(
            canvas.min + egui::vec2(25.0 + offset, 190.0 + offset),
            egui::vec2((canvas.width() * 0.55).min(400.0), 45.0),
        );
        sc_render::paint_geometry(painter, viewport, rect, style.technology(layer.id));
        if index == 0 {
            let mut pin = style.technology(layer.id);
            pin.fill = pin.stroke.color.gamma_multiply(0.62);
            pin.pattern = FillPattern::None;
            sc_render::paint_geometry(
                painter,
                viewport,
                egui::Rect::from_min_size(rect.min + egui::vec2(10.0, 5.0), egui::vec2(25.0, 35.0)),
                pin,
            );
            let mut obstruction = style.technology(layer.id);
            obstruction.pattern = FillPattern::Cross;
            sc_render::paint_geometry(
                painter,
                viewport,
                egui::Rect::from_min_size(rect.min + egui::vec2(60.0, 5.0), egui::vec2(40.0, 35.0)),
                obstruction,
            );
        }
    }
}

fn preview_cuts_overview(
    painter: &egui::Painter,
    viewport: &sc_render::Viewport,
    canvas: egui::Rect,
    style: &RenderStyle,
    layers: &[&TechnologyLayer],
) {
    if let Some(cut) = layers
        .iter()
        .find(|layer| layer.kind == TechnologyLayerKind::Cut)
    {
        for i in 0..8_u16 {
            sc_render::paint_geometry(
                painter,
                viewport,
                egui::Rect::from_min_size(
                    canvas.min + egui::vec2(25.0 + f32::from(i) * 18.0, 335.0),
                    egui::vec2(12.0, 12.0),
                ),
                style.technology(cut.id),
            );
        }
    }
    painter.rect_stroke(
        egui::Rect::from_min_size(
            canvas.min + egui::vec2(20.0, 185.0),
            egui::vec2((canvas.width() * 0.55).min(400.0) + 15.0, 60.0),
        ),
        0.0,
        egui::Stroke::new(
            2.0,
            style.object(sc_render::ObjectRole::Selection).stroke.color,
        ),
        egui::StrokeKind::Outside,
    );
    painter.text(
        canvas.min + egui::vec2(25.0, 375.0),
        egui::Align2::LEFT_TOP,
        "Overview: pattern suppressed below three pixels",
        egui::FontId::proportional(12.0),
        style.object(sc_render::ObjectRole::Text).stroke.color,
    );
    for layer in layers
        .iter()
        .filter(|layer| layer.kind == TechnologyLayerKind::Routing)
        .take(1)
    {
        sc_render::paint_geometry(
            painter,
            viewport,
            egui::Rect::from_min_size(
                canvas.min + egui::vec2(25.0, 400.0),
                egui::vec2(canvas.width() - 50.0, 2.0),
            ),
            style.technology(layer.id),
        );
    }
}

/// Only a numeric signature and resolved tokens are retained. No geometry or names.
pub fn install(ctx: &Context, catalog: &[TechnologyLayer]) {
    let scheme = selected_scheme(ctx);
    let dark = ctx.style_of(ctx.theme()).visuals.dark_mode;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    dark.hash(&mut hash);
    scheme.hash(&mut hash);
    for layer in catalog {
        (
            layer.id,
            layer.kind as u8,
            layer.direction.map(|d| d as u8),
            layer.stack_order,
            layer.lower_routing_layer,
        )
            .hash(&mut hash);
    }
    let signature = hash.finish();
    let id = egui::Id::unique("layer-style-signature");
    if ctx.data(|data| data.get_temp::<u64>(id)) != Some(signature) {
        sc_render::install_style(ctx, Arc::new(resolve(catalog, dark, scheme)));
        ctx.data_mut(|data| data.insert_temp(id, signature));
    }
}

#[must_use]
pub fn resolve(catalog: &[TechnologyLayer], dark: bool, scheme: LayerScheme) -> RenderStyle {
    let mut result = object_tokens(dark, scheme);
    let mut routing: Vec<_> = catalog
        .iter()
        .filter(|layer| layer.kind == TechnologyLayerKind::Routing)
        .collect();
    routing.sort_by_key(|layer| (layer.stack_order, layer.id));
    for (index, layer) in routing.iter().enumerate() {
        let color = match scheme {
            LayerScheme::Generated => generated_color(index, routing.len(), dark),
            LayerScheme::Classic => classic_color(index, dark),
        };
        let pattern = match layer.direction {
            Some(RoutingDirection::Horizontal) => FillPattern::Diagonal,
            Some(RoutingDirection::Vertical) => FillPattern::ReverseDiagonal,
            Some(RoutingDirection::Diag45) => FillPattern::Horizontal,
            Some(RoutingDirection::Diag135) => FillPattern::Vertical,
            None => FillPattern::Dots,
        };
        result.technologies.push((
            layer.id,
            GeometryStyle {
                fill: color.gamma_multiply(if dark { 0.15 } else { 0.12 }),
                pattern,
                pattern_color: color.gamma_multiply(0.45),
                ..GeometryStyle::outline(color)
            },
        ));
    }
    result.technologies.sort_by_key(|(id, _)| *id);
    let mut others = Vec::new();
    for layer in catalog
        .iter()
        .filter(|layer| layer.kind != TechnologyLayerKind::Routing)
    {
        let style = nonrouting_style(&result, layer, dark);
        others.push((layer.id, style));
    }
    result.technologies.extend(others);
    result.technologies.sort_by_key(|(id, _)| *id);
    result
}

fn nonrouting_style(style: &RenderStyle, layer: &TechnologyLayer, dark: bool) -> GeometryStyle {
    let rgb = Color32::from_rgb;
    let mut resolved = if layer.kind == TechnologyLayerKind::Cut {
        layer
            .lower_routing_layer
            .map_or(style.unknown, |id| style.technology(id))
    } else {
        // Device semantics are explicit metadata, never inferred from names.
        let color = match layer.kind {
            TechnologyLayerKind::Masterslice => {
                if dark {
                    rgb(132, 175, 143)
                } else {
                    rgb(69, 110, 79)
                }
            }
            TechnologyLayerKind::Overlap => {
                if dark {
                    rgb(183, 161, 124)
                } else {
                    rgb(119, 94, 55)
                }
            }
            TechnologyLayerKind::Implant => {
                if dark {
                    rgb(157, 165, 189)
                } else {
                    rgb(85, 96, 125)
                }
            }
            _ => style.unknown.stroke.color,
        };
        GeometryStyle::outline(color)
    };
    resolved.cut = layer.kind == TechnologyLayerKind::Cut;
    resolved.pattern = if resolved.cut {
        FillPattern::None
    } else {
        FillPattern::Dots
    };
    resolved.fill = if resolved.cut {
        Color32::TRANSPARENT
    } else {
        resolved.stroke.color.gamma_multiply(0.08)
    };
    resolved
}

#[allow(
    clippy::too_many_lines,
    reason = "the two theme token tables and classic overrides are kept together for review"
)]
fn object_tokens(dark: bool, scheme: LayerScheme) -> RenderStyle {
    let rgb = Color32::from_rgb;
    let mut result = RenderStyle::neutral(&if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    });
    result.background = if dark {
        rgb(13, 18, 24)
    } else {
        rgb(246, 248, 250)
    };
    let text = if dark {
        rgb(224, 232, 240)
    } else {
        rgb(30, 42, 54)
    };
    let colors = if dark {
        [
            rgb(210, 140, 240),
            rgb(0, 220, 220),
            rgb(128, 139, 152),
            rgb(128, 139, 152),
            rgb(136, 68, 68),
            rgb(180, 100, 210),
            rgb(230, 205, 80),
            rgb(219, 144, 115),
            rgb(235, 208, 80),
            rgb(95, 180, 110),
            text,
            rgb(255, 165, 0),
            rgb(255, 111, 83),
            text,
            text,
            rgb(245, 216, 74),
        ]
    } else {
        [
            rgb(117, 57, 150),
            rgb(0, 111, 122),
            rgb(104, 116, 129),
            rgb(104, 116, 129),
            rgb(151, 89, 89),
            rgb(133, 55, 157),
            rgb(146, 119, 0),
            rgb(153, 80, 48),
            rgb(145, 112, 0),
            rgb(42, 123, 66),
            text,
            rgb(174, 88, 0),
            rgb(203, 49, 24),
            text,
            text,
            rgb(135, 104, 0),
        ]
    };
    for (target, color) in result.objects.iter_mut().zip(colors) {
        *target = GeometryStyle::outline(color);
    }
    if dark && scheme == LayerScheme::Classic {
        // Exact object tokens from the approved classic canvas specification.
        result.background = Color32::BLACK;
        for (role, color) in [
            (sc_render::ObjectRole::Macro, rgb(0, 255, 255)),
            (sc_render::ObjectRole::Die, rgb(128, 128, 128)),
            (sc_render::ObjectRole::Core, rgb(128, 128, 128)),
            (sc_render::ObjectRole::Voltage, rgb(128, 0, 128)),
            (sc_render::ObjectRole::Bound, rgb(255, 255, 0)),
            (sc_render::ObjectRole::Hard, rgb(255, 255, 0)),
            (sc_render::ObjectRole::Soft, rgb(0, 128, 0)),
            (sc_render::ObjectRole::Partial, Color32::WHITE),
            (sc_render::ObjectRole::Text, Color32::WHITE),
            (sc_render::ObjectRole::Logical, Color32::WHITE),
            (sc_render::ObjectRole::Timing, rgb(255, 255, 0)),
        ] {
            result.objects[role as usize] = GeometryStyle::outline(color);
        }
    }
    result.objects[sc_render::ObjectRole::Selection as usize] = GeometryStyle::outline(if dark {
        Color32::WHITE
    } else {
        rgb(12, 18, 24)
    });
    result.unknown = GeometryStyle::outline(if dark {
        rgb(163, 174, 185)
    } else {
        rgb(86, 99, 111)
    });
    result.continuous = [rgb(53, 93, 140), rgb(83, 167, 150), rgb(240, 201, 91)];
    result
}

/// CSS Color 4 OKLCH. Reduce chroma at fixed hue/lightness until inside sRGB.
/// Palette performs the published colour conversion; no custom conversion matrix.
#[allow(clippy::cast_precision_loss)]
fn generated_color(index: usize, count: usize, dark: bool) -> Color32 {
    let lightness = if dark {
        [0.76, 0.84, 0.68][index % 3]
    } else {
        [0.48, 0.56, 0.40][index % 3]
    };
    let hue = 25.0 + 360.0 * index as f32 / count.max(1) as f32;
    let mut chroma = 0.18;
    loop {
        let color: Srgb<f32> = Srgb::from_color_unclamped(Oklch::new(lightness, chroma, hue));
        if [color.red, color.green, color.blue]
            .iter()
            .all(|v| (0.0..=1.0).contains(v))
            || chroma < 0.001
        {
            let pixel: Srgb<u8> = color.into_format();
            return Color32::from_rgb(pixel.red, pixel.green, pixel.blue);
        }
        chroma *= 0.90;
    }
}

fn classic_color(index: usize, dark: bool) -> Color32 {
    const DARK: [(u8, u8, u8); 8] = [
        (0, 220, 220),
        (233, 148, 237),
        (240, 190, 85),
        (130, 205, 125),
        (100, 165, 245),
        (235, 130, 115),
        (190, 180, 245),
        (205, 205, 115),
    ];
    const LIGHT: [(u8, u8, u8); 8] = [
        (0, 113, 122),
        (146, 64, 153),
        (151, 108, 20),
        (57, 125, 51),
        (42, 99, 171),
        (164, 65, 49),
        (103, 85, 163),
        (116, 116, 24),
    ];
    let (r, g, b) = if dark {
        DARK[index % DARK.len()]
    } else {
        LIGHT[index % LIGHT.len()]
    };
    Color32::from_rgb(r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalog(count: u32) -> Vec<TechnologyLayer> {
        (0..count)
            .map(|id| TechnologyLayer {
                id,
                name: format!("routing-{id}"),
                kind: TechnologyLayerKind::Routing,
                direction: Some(if id % 2 == 0 {
                    RoutingDirection::Horizontal
                } else {
                    RoutingDirection::Vertical
                }),
                stack_order: id,
                lower_routing_layer: None,
                content: LayerContent::Unknown,
            })
            .collect()
    }
    #[test]
    fn classic_dark_preserves_approved_object_tokens() {
        use sc_render::ObjectRole;
        let style = resolve(&catalog(6), true, LayerScheme::Classic);
        assert_eq!(style.background, Color32::BLACK);
        for (role, color) in [
            (ObjectRole::Cell, Color32::from_rgb(210, 140, 240)),
            (ObjectRole::Macro, Color32::CYAN),
            (ObjectRole::Voltage, Color32::from_rgb(128, 0, 128)),
            (ObjectRole::Row, Color32::from_rgb(136, 68, 68)),
            (ObjectRole::Bound, Color32::YELLOW),
            (ObjectRole::Soft, Color32::from_rgb(0, 128, 0)),
            (ObjectRole::Selection, Color32::WHITE),
        ] {
            assert_eq!(style.object(role).stroke.color, color);
        }
    }
    #[test]
    fn complete_catalog_controls_deterministic_palette_in_both_themes() {
        for count in [6, 10, 16, 32] {
            for dark in [false, true] {
                let mut catalog = catalog(count);
                let a = resolve(&catalog, dark, LayerScheme::Generated);
                catalog.reverse();
                let b = resolve(&catalog, dark, LayerScheme::Generated);
                assert_eq!(a.technologies, b.technologies);
                assert_eq!(a.technologies.len(), usize::try_from(count).unwrap_or(0));
                assert!(
                    a.technologies
                        .windows(2)
                        .all(|pair| pair[0].1.stroke.color != pair[1].1.stroke.color)
                );
                assert!(
                    a.technologies
                        .iter()
                        .all(|(_, style)| style.stroke.color != a.background)
                );
            }
        }
    }
    #[test]
    fn cuts_inherit_only_established_routing_and_unknown_direction_is_explicit() {
        let mut catalog = catalog(2);
        catalog[0].direction = None;
        catalog.push(TechnologyLayer {
            id: 9,
            name: "contact".into(),
            kind: TechnologyLayerKind::Cut,
            direction: None,
            stack_order: 2,
            lower_routing_layer: Some(0),
            content: LayerContent::Unknown,
        });
        let style = resolve(&catalog, true, LayerScheme::Generated);
        assert_eq!(style.technology(0).pattern, FillPattern::Dots);
        assert_eq!(style.technology(9).stroke, style.technology(0).stroke);
        assert!(style.technology(9).cut);
        catalog[2].lower_routing_layer = None;
        let style = resolve(&catalog, true, LayerScheme::Generated);
        assert_eq!(style.technology(9).stroke, style.unknown.stroke);
    }

    /// Machado, Oliveira and Fernandes (2009), full severity matrices, linear RGB.
    /// This checks boundary/background contrast, not pairwise hue discrimination.
    #[test]
    fn simulated_colour_vision_keeps_boundaries_and_selection_visible() {
        const MATRICES: [[[f32; 3]; 3]; 2] = [
            [
                [0.152_286, 1.052_583, -0.204_868],
                [0.114_503, 0.786_281, 0.099_216],
                [-0.003_882, -0.048_116, 1.051_998],
            ],
            [
                [0.367_322, 0.860_646, -0.227_968],
                [0.280_085, 0.672_501, 0.047_413],
                [-0.011_820, 0.042_940, 0.968_881],
            ],
        ];
        fn luminance(color: Color32, matrix: [[f32; 3]; 3]) -> f32 {
            let linear = Srgb::new(
                f32::from(color.r()) / 255.0,
                f32::from(color.g()) / 255.0,
                f32::from(color.b()) / 255.0,
            )
            .into_linear();
            let channels = [linear.red, linear.green, linear.blue];
            let transformed = matrix.map(|row| {
                row.iter()
                    .zip(channels)
                    .map(|(a, b)| a * b)
                    .sum::<f32>()
                    .clamp(0.0, 1.0)
            });
            transformed[0] * 0.2126 + transformed[1] * 0.7152 + transformed[2] * 0.0722
        }
        fn contrast(a: f32, b: f32) -> f32 {
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }
        for count in [6, 10, 16, 32] {
            for dark in [false, true] {
                for matrix in MATRICES {
                    let style = resolve(&catalog(count), dark, LayerScheme::Generated);
                    let background = luminance(style.background, matrix);
                    for (_, layer) in &style.technologies {
                        assert!(
                            contrast(luminance(layer.stroke.color, matrix), background) >= 2.0,
                            "boundary/background count {count} dark {dark}"
                        );
                    }
                    assert!(
                        contrast(
                            luminance(
                                style.object(sc_render::ObjectRole::Selection).stroke.color,
                                matrix
                            ),
                            background
                        ) >= 12.0
                    );
                }
            }
        }
    }
}
