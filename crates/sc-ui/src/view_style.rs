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

/// The colour of an error or a lost connection in the active scheme and theme.
#[must_use]
pub fn alert_color(ctx: &Context) -> Color32 {
    sc_render::style_for(ctx)
        .object(sc_render::ObjectRole::Alert)
        .stroke
        .color
}

/// The colour of a quiet message (the text colour, dimmed) in the active scheme and theme.
#[must_use]
pub fn quiet_color(ctx: &Context) -> Color32 {
    sc_render::style_for(ctx)
        .object(sc_render::ObjectRole::Text)
        .stroke
        .color
        .gamma_multiply(0.7)
}

/// The colour of an empty canvas in the active scheme and theme.
#[must_use]
pub fn backdrop_color(ctx: &Context) -> Color32 {
    sc_render::style_for(ctx).background
}

#[must_use]
pub fn selected_scheme(ctx: &Context) -> LayerScheme {
    ctx.data(|data| data.get_temp(egui::Id::unique("layer-scheme")))
        .unwrap_or_default()
}

/// The colour scheme select of the Layers panel: Generated or Classic, as the select of the kit.
pub fn scheme_select(ui: &mut egui::Ui) {
    let mut scheme = selected_scheme(ui.ctx());
    let name = |s: LayerScheme| match s {
        LayerScheme::Generated => "Generated",
        LayerScheme::Classic => "Classic",
    };
    let items = [LayerScheme::Generated, LayerScheme::Classic];
    if let Some(i) = crate::kit::layers::ghost_select(
        ui,
        name(scheme),
        &items.map(name),
        SCHEME_SELECT_WIDTH,
        "Colour scheme",
    ) {
        scheme = items[i];
    }
    set_scheme(ui.ctx(), scheme);
}

/// Selects the colour scheme of the layers of `ctx`, as the select of the Layers panel does.
pub fn set_scheme(ctx: &Context, scheme: LayerScheme) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("layer-scheme"), scheme));
}

/// The width of the colour scheme select, for the filter field beside it.
pub const SCHEME_SELECT_WIDTH: f32 = 104.0;

/// The layers whose fill is switched to dense dots (the per-layer option of the layer panel):
/// the pattern becomes the dense dots in the colour of the outline, so that names on top stay
/// readable; the fill and the outline stay.
pub fn with_dense_dots(
    technologies: &mut [(u32, GeometryStyle)],
    dense: &std::collections::BTreeSet<u16>,
) {
    for (id, g) in technologies.iter_mut() {
        if u16::try_from(*id).is_ok_and(|g| dense.contains(&g)) && !g.cut {
            g.pattern = FillPattern::DotsDense;
            g.pattern_color = g.stroke.color.gamma_multiply(0.6);
        }
    }
}

/// The object role of a placement kind: the one colour of the canvas and of the Layers tab.
#[must_use]
pub fn placement_role(kind: sc_tiles::Kind) -> sc_render::ObjectRole {
    use sc_render::ObjectRole;
    use sc_tiles::Kind;
    match kind {
        Kind::Rows => ObjectRole::Row,
        Kind::Blockages => ObjectRole::Bound,
        Kind::Macros => ObjectRole::Block,
        Kind::IoCells => ObjectRole::Io,
        Kind::Instances => ObjectRole::Cell,
        Kind::Pins => ObjectRole::Macro,
        _ => ObjectRole::Timing,
    }
}

/// The opacity percent a layer is drawn with when the panel has not changed it: the look of its
/// style as the scheme gives it.
#[must_use]
pub fn default_opacity(cut: bool) -> u8 {
    if cut { 80 } else { 70 }
}

/// The per-layer opacity of the layer panel: the fill and the pattern of the chosen layers are
/// scaled from the default opacity to the chosen one (the outline stays). A table of one entry per
/// technology layer, so the work does not grow with the design.
pub fn with_opacity(
    technologies: &mut [(u32, GeometryStyle)],
    opacity: &std::collections::BTreeMap<u16, u8>,
) {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the alpha is clamped to 0..=255 first"
    )]
    let scale = |c: Color32, f: f32| {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        Color32::from_rgba_unmultiplied(r, g, b, (f32::from(a) * f).round().clamp(0.0, 255.0) as u8)
    };
    for (id, g) in technologies.iter_mut() {
        let Some(pct) = u16::try_from(*id).ok().and_then(|g| opacity.get(&g)) else {
            continue;
        };
        let f = f32::from(*pct) / f32::from(default_opacity(g.cut));
        g.fill = scale(g.fill, f);
        g.pattern_color = scale(g.pattern_color, f);
    }
}

/// The technology catalog of an opened archive, in library order: metal layers are routing
/// layers with their preferred direction, cut layers take the metal below, the rest are device
/// layers. A layer has source geometry when the archive has tiles for it.
#[must_use]
pub fn catalog_of(meta: &sc_tiles::route::ClientMeta) -> Vec<TechnologyLayer> {
    let mut below = None;
    (0..meta.tech.len())
        .map(|i| {
            let id = u32::try_from(i).unwrap_or(u32::MAX);
            let routing = meta.tech_routing.get(i).copied().unwrap_or(false);
            let cut = meta.tech_cut.get(i).copied().unwrap_or(false);
            let kind = if routing {
                TechnologyLayerKind::Routing
            } else if cut {
                TechnologyLayerKind::Cut
            } else {
                TechnologyLayerKind::Masterslice
            };
            let layer = TechnologyLayer {
                id,
                name: meta.tech[i].clone(),
                kind,
                direction: match meta.tech_dir.get(i) {
                    Some(sc_tiles::TechDirection::Horizontal) if routing => {
                        Some(RoutingDirection::Horizontal)
                    }
                    Some(sc_tiles::TechDirection::Vertical) if routing => {
                        Some(RoutingDirection::Vertical)
                    }
                    _ => None,
                },
                stack_order: id,
                lower_routing_layer: if cut { below } else { None },
                content: u16::try_from(i)
                    .ok()
                    .filter(|g| meta.groups.contains(g))
                    .map_or(LayerContent::NoSourceGeometry, |_| {
                        LayerContent::SourceGeometry
                    }),
            };
            if routing {
                below = Some(id);
            }
            layer
        })
        .collect()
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
    let mut hash = sc_core::digest::StableHasher::new();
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
                tier: weight_tier(index, routing.len()),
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
    // The ruler is moved apart from the layers it is drawn over, the macro from everything.
    let mut under = vec![result.background];
    under.extend(result.technologies.iter().map(|(_, g)| g.stroke.color));
    let ruler = signature_color(
        result.object(sc_render::ObjectRole::Ruler).stroke.color,
        &under,
        result.background,
        4.5,
    );
    result.objects[sc_render::ObjectRole::Ruler as usize] = GeometryStyle::outline(ruler);
    apply_macro_style(&mut result, dark);
    apply_io_style(&mut result, dark);
    result.obstruction_alpha = if dark {
        OBSTRUCTION_HATCH_ALPHA_DARK
    } else {
        OBSTRUCTION_HATCH_ALPHA_LIGHT
    };
    result
}

/// The style of a macro. It hides the rows and cells under it (the fill is the canvas colour at
/// full alpha), has dense dots and a 1.5 point outline in the signature colour: the accent of
/// the app, moved in lightness and chroma only as far as it takes to keep it apart from the
/// cell, row and ruler colours, the canvas and every technology layer, for normal vision and
/// the two common deficiencies.
fn apply_macro_style(result: &mut RenderStyle, dark: bool) {
    use sc_render::ObjectRole;
    let accent = sc_craft_adapter::theme::tokens(if dark {
        sc_craft_adapter::theme::Brightness::Dark
    } else {
        sc_craft_adapter::theme::Brightness::Light
    })
    .accent;
    let mut others = vec![
        result.background,
        result.object(ObjectRole::Cell).stroke.color,
        result.object(ObjectRole::Row).stroke.color,
        result.object(ObjectRole::Ruler).stroke.color,
    ];
    others.extend(result.technologies.iter().map(|(_, g)| g.stroke.color));
    let signature = signature_color(accent, &others, result.background, 3.0);
    result.objects[ObjectRole::Block as usize] = GeometryStyle {
        stroke: egui::Stroke::new(1.5, signature),
        fill: result.background,
        pattern: FillPattern::DotsDense,
        pattern_color: signature,
        ..GeometryStyle::outline(signature)
    };
}

/// The style of an I/O cell: the style of a macro (opaque canvas fill, dense dots, a 1.5 point
/// outline of each cell) in a colour of its own, so that a pad ring and the macros inside it stay
/// apart. The colour is the accent of the app (not the macro colour after its adjustment)
/// turned half way round the hue circle (the complement: the accent is red-orange, so the pads
/// are blue-green), with its lightness and chroma, moved only as far as it takes to keep it apart from the macro colour and from the
/// colours the macro is kept apart from, for normal vision and the two deficiencies, at a
/// contrast of at least 3 on the canvas.
fn apply_io_style(result: &mut RenderStyle, dark: bool) {
    use sc_render::ObjectRole;
    let accent = sc_craft_adapter::theme::tokens(if dark {
        sc_craft_adapter::theme::Brightness::Dark
    } else {
        sc_craft_adapter::theme::Brightness::Light
    })
    .accent;
    let lch = Oklch::from_color_unclamped(Srgb::new(
        f32::from(accent.r()) / 255.0,
        f32::from(accent.g()) / 255.0,
        f32::from(accent.b()) / 255.0,
    ));
    let complement = oklch_color(lch.l, lch.chroma, lch.hue.into_degrees() + 180.0);
    let mut others = vec![
        result.background,
        result.object(ObjectRole::Block).stroke.color,
        result.object(ObjectRole::Cell).stroke.color,
        result.object(ObjectRole::Row).stroke.color,
        result.object(ObjectRole::Ruler).stroke.color,
        // The I/O pins and the cell pins of the placement group are drawn over and beside the pads.
        result.object(ObjectRole::Timing).stroke.color,
        result.object(ObjectRole::Macro).stroke.color,
    ];
    others.extend(result.technologies.iter().map(|(_, g)| g.stroke.color));
    let color = signature_color(complement, &others, result.background, 3.0);
    result.objects[ObjectRole::Io as usize] = GeometryStyle {
        stroke: egui::Stroke::new(1.5, color),
        fill: result.background,
        pattern: FillPattern::DotsDense,
        pattern_color: color,
        ..GeometryStyle::outline(color)
    };
}

/// Machado, Oliveira and Fernandes (2009), severity 1.0, linear RGB: normal vision, protanopia
/// and deuteranopia.
pub(crate) const VISION: [(&str, [[f32; 3]; 3]); 3] = [
    (
        "normal",
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    ),
    (
        "protanopia",
        [
            [0.152_286, 1.052_583, -0.204_868],
            [0.114_503, 0.786_281, 0.099_216],
            [-0.003_882, -0.048_116, 1.051_998],
        ],
    ),
    (
        "deuteranopia",
        [
            [0.367_322, 0.860_646, -0.227_968],
            [0.280_085, 0.672_501, 0.047_413],
            [-0.011_820, 0.042_940, 0.968_881],
        ],
    ),
];

/// The `OKLab` distance of two colours as seen with `matrix`.
pub(crate) fn seen_distance(a: Color32, b: Color32, matrix: [[f32; 3]; 3]) -> f32 {
    use palette::Oklab;
    let lab = |c: Color32| {
        let linear = Srgb::new(
            f32::from(c.r()) / 255.0,
            f32::from(c.g()) / 255.0,
            f32::from(c.b()) / 255.0,
        )
        .into_linear();
        let v = [linear.red, linear.green, linear.blue];
        let t = matrix.map(|row| {
            row.iter()
                .zip(v)
                .map(|(m, x)| m * x)
                .sum::<f32>()
                .clamp(0.0, 1.0)
        });
        Oklab::from_color_unclamped(palette::LinSrgb::new(t[0], t[1], t[2]))
    };
    let (x, y) = (lab(a), lab(b));
    ((x.l - y.l).powi(2) + (x.a - y.a).powi(2) + (x.b - y.b).powi(2)).sqrt()
}

/// The smallest `OKLab` distance of `color` to any of `others`, over the three kinds of vision.
fn apart(color: Color32, others: &[Color32]) -> f32 {
    VISION
        .iter()
        .flat_map(|(_, m)| others.iter().map(move |o| seen_distance(color, *o, *m)))
        .fold(f32::MAX, f32::min)
}

/// The luminance contrast ratio of two colours as seen with `matrix`.
pub(crate) fn seen_contrast(a: Color32, b: Color32, matrix: [[f32; 3]; 3]) -> f32 {
    let luminance = |c: Color32| {
        let linear = Srgb::new(
            f32::from(c.r()) / 255.0,
            f32::from(c.g()) / 255.0,
            f32::from(c.b()) / 255.0,
        )
        .into_linear();
        let v = [linear.red, linear.green, linear.blue];
        let t = matrix.map(|row| {
            row.iter()
                .zip(v)
                .map(|(m, x)| m * x)
                .sum::<f32>()
                .clamp(0.0, 1.0)
        });
        t[0] * 0.2126 + t[1] * 0.7152 + t[2] * 0.0722
    };
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// The smallest contrast of `color` to `back` over the three kinds of vision.
fn contrast_on(color: Color32, back: Color32) -> f32 {
    VISION
        .iter()
        .map(|(_, m)| seen_contrast(color, back, *m))
        .fold(f32::MAX, f32::min)
}

/// The distance the signature colour aims for: above the 0.04 that the checks ask for.
const SIGNATURE_APART: f32 = 0.05;

/// `accent` itself when it is apart from `others`, else the nearest colour of its hue (by steps
/// of lightness, then of chroma) that is; the best found when none is.
#[allow(clippy::cast_precision_loss)]
fn signature_color(
    accent: Color32,
    others: &[Color32],
    back: Color32,
    min_contrast: f32,
) -> Color32 {
    let score = |c: Color32| {
        if contrast_on(c, back) >= min_contrast {
            apart(c, others)
        } else {
            0.0
        }
    };
    let lch = Oklch::from_color_unclamped(Srgb::new(
        f32::from(accent.r()) / 255.0,
        f32::from(accent.g()) / 255.0,
        f32::from(accent.b()) / 255.0,
    ));
    let mut best = (score(accent), accent);
    if best.0 >= SIGNATURE_APART {
        return accent;
    }
    for step in 1..=14 {
        for sign in [1.0_f32, -1.0] {
            for chroma in [1.0_f32, 0.7, 1.3] {
                let color = oklch_color(
                    (lch.l + sign * 0.03 * step as f32).clamp(0.05, 0.98),
                    lch.chroma * chroma,
                    lch.hue.into_degrees(),
                );
                let d = score(color);
                if d >= SIGNATURE_APART {
                    return color;
                }
                if d > best.0 {
                    best = (d, color);
                }
            }
        }
    }
    best.1
}

/// The colour of an `OKLCH` triple; the chroma is reduced until it is inside sRGB.
fn oklch_color(lightness: f32, chroma: f32, hue: f32) -> Color32 {
    let mut chroma = chroma;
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
    // The highlight of an action, the alert and the ruler are outside the layer ramp, like the selection.
    for (role, dark_color, light_color) in [
        (
            sc_render::ObjectRole::Highlight,
            rgb(245, 216, 74),
            rgb(135, 104, 0),
        ),
        (
            sc_render::ObjectRole::Alert,
            rgb(255, 120, 90),
            rgb(190, 50, 30),
        ),
        (
            sc_render::ObjectRole::Ruler,
            rgb(90, 200, 255),
            rgb(0, 90, 160),
        ),
    ] {
        result.objects[role as usize] =
            GeometryStyle::outline(if dark { dark_color } else { light_color });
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

/// The colours of the data series on the canvas overlays: one per net, the three segments of a
/// timing path and one per rule of the design rule check. Each series keeps its members apart
/// for normal vision and the two common deficiencies (0.04 in `OKLab`, checked in the tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayTokens {
    /// Per-net colours, in the order the nets are numbered.
    pub nets: [Color32; 6],
    /// Network latency, cell delay and wire delay of a timing path.
    pub timing: [Color32; 3],
    /// Short, spacing, end-of-line, minimum area, cut and enclosure rules.
    pub drc: [Color32; 6],
    /// The sequential scale of a clock arrival: early, middle and late. The lightness rises with
    /// the arrival in both themes; the stops of the dark theme are the ones of the design.
    pub arrival: [Color32; 3],
    /// The twelve hues of the hierarchy colours: OKLCH hues every 30 degrees from 20 at chroma
    /// 0.12 with a lightness for each (`HIER_LIGHTNESS`), darker in the light theme. Used for slots 0 to 11 in the tree, the palette, the legend and the layer.
    pub hier: [Color32; 12],
    /// The route map: the use or demand of the routing grid, and its overflow. The two stay
    /// apart for normal vision and the two common deficiencies (checked in the tests).
    pub heat: [Color32; 2],
}

/// The alpha of the fill of a coloured cell at a lightness of 100 percent of the layer opacity.
pub const HIER_FILL: f32 = 0.42;
/// The alpha of a bin of the far-zoom raster at full cover.
pub const HIER_RASTER: f32 = 0.72;

/// The lightness of each of the twelve hues in the dark theme and in the light one. The mock-up
/// alternates 0.80 and 0.70; with that two pairs of hues are 0.016 and 0.040 apart for protanopia and
/// six pairs fall below 0.04 for deuteranopia, so the lightness of each hue is a step of 0.02 chosen
/// (a search from the mock-up values that moves each as little as it can) for 0.04 of `OKLab` between
/// every two hues under all three vision models and a contrast of 3 against the canvas.
const HIER_LIGHTNESS: [[f32; 12]; 2] = [
    [
        0.86, 0.66, 0.80, 0.72, 0.80, 0.70, 0.72, 0.64, 0.86, 0.80, 0.76, 0.64,
    ],
    [
        0.64, 0.42, 0.57, 0.49, 0.61, 0.47, 0.59, 0.40, 0.57, 0.47, 0.53, 0.42,
    ],
];

/// The twelve hierarchy hues of a theme (see [`OverlayTokens::hier`]).
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "the index of a hue, at most 11")]
pub fn hier_hues(dark: bool) -> [Color32; 12] {
    let l = &HIER_LIGHTNESS[usize::from(!dark)];
    std::array::from_fn(|i| oklch_color(l[i], 0.12, 20.0 + 30.0 * i as f32))
}

#[cfg(test)]
fn luminance_of(c: Color32) -> f32 {
    let lin = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

/// The colour of an arrival `t` (0 to 1 of the scale) on the stops `stops`: a straight blend in
/// sRGB between the two stops that bracket it, clamped at the ends.
#[must_use]
#[allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a blend of two colours with the short names of the blend; the channel is rounded and clamped to 0 to 255"
)]
pub fn arrival_color(stops: &[Color32; 3], t: f32) -> Color32 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (a, b, u) = if t <= 0.5 {
        (stops[0], stops[1], t / 0.5)
    } else {
        (stops[1], stops[2], (t - 0.5) / 0.5)
    };
    let mix = |x: u8, y: u8| -> u8 {
        let v = f32::from(x) + (f32::from(y) - f32::from(x)) * u;
        v.round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// The overlay series colours of a theme.
#[must_use]
pub fn overlay_tokens(dark: bool) -> OverlayTokens {
    let rgb = Color32::from_rgb;
    if dark {
        OverlayTokens {
            nets: [
                rgb(0, 220, 220),
                rgb(216, 124, 206),
                rgb(133, 227, 159),
                rgb(100, 165, 245),
                rgb(237, 105, 125),
                rgb(243, 153, 54),
            ],
            timing: [rgb(128, 139, 152), rgb(100, 165, 245), rgb(190, 180, 245)],
            drc: [
                rgb(255, 77, 77),
                rgb(240, 135, 96),
                rgb(255, 194, 102),
                rgb(245, 94, 173),
                rgb(228, 148, 191),
                rgb(243, 160, 167),
            ],
            arrival: [rgb(61, 123, 217), rgb(70, 198, 184), rgb(232, 224, 106)],
            hier: hier_hues(true),
            heat: [rgb(100, 165, 245), rgb(243, 153, 54)],
        }
    } else {
        OverlayTokens {
            nets: [
                rgb(0, 110, 110),
                rgb(113, 33, 120),
                rgb(89, 126, 89),
                rgb(45, 100, 155),
                rgb(119, 44, 56),
                rgb(130, 74, 19),
            ],
            timing: [rgb(89, 97, 106), rgb(49, 100, 163), rgb(133, 125, 171)],
            drc: [
                rgb(138, 6, 5),
                rgb(182, 79, 13),
                rgb(173, 124, 70),
                rgb(165, 43, 82),
                rgb(136, 103, 142),
                rgb(169, 108, 121),
            ],
            arrival: [rgb(52, 84, 170), rgb(0, 106, 100), rgb(128, 110, 0)],
            hier: hier_hues(false),
            heat: [rgb(20, 70, 150), rgb(150, 65, 0)],
        }
    }
}

/// Everything the overlay primitives of the kit draw with: the roles of the layout style and the
/// series colours. A primitive takes no colour of its own, only one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayStyle {
    /// Cells of a net or a path, fly-lines, pins.
    pub highlight: Color32,
    /// The picked object and the path line.
    pub selection: Color32,
    /// Markers and failures.
    pub alert: Color32,
    /// Label text.
    pub text: Color32,
    /// The canvas, for halos and hollow pins.
    pub back: Color32,
    /// The series colours.
    pub series: OverlayTokens,
}

/// The overlay style of the active scheme and theme.
#[must_use]
pub fn overlay_style(ctx: &Context) -> OverlayStyle {
    use sc_render::ObjectRole;
    let style = sc_render::style_for(ctx);
    let dark = ctx.style_of(ctx.theme()).visuals.dark_mode;
    OverlayStyle {
        highlight: style.object(ObjectRole::Highlight).stroke.color,
        selection: style.object(ObjectRole::Selection).stroke.color,
        alert: style.object(ObjectRole::Alert).stroke.color,
        text: style.object(ObjectRole::Text).stroke.color,
        back: style.background,
        series: overlay_tokens(dark),
    }
}

/// The alpha of the hatch of an obstruction in the dark theme: the lines are light on a dark
/// canvas, so a small alpha is enough.
pub const OBSTRUCTION_HATCH_ALPHA_DARK: f32 = 0.25;

/// The alpha of the hatch of an obstruction in the light theme: dark lines on a light canvas fade
/// more, so a little more.
pub const OBSTRUCTION_HATCH_ALPHA_LIGHT: f32 = 0.30;

/// The look of the obstructions of a technology layer whose style is `g`, with the hatch at
/// `alpha` ([`OBSTRUCTION_HATCH_ALPHA_DARK`], [`OBSTRUCTION_HATCH_ALPHA_LIGHT`]): the outline of the
/// layer colour and a sparse cross hatch at low alpha, never a fill. An obstruction says that
/// nothing is routed there, so it must not hide the pins and wires on or under it.
#[must_use]
pub fn obstruction_style(g: &GeometryStyle, alpha: f32) -> GeometryStyle {
    GeometryStyle {
        fill: Color32::TRANSPARENT,
        pattern: FillPattern::Cross,
        pattern_color: g.stroke.color.gamma_multiply(alpha),
        cut: false,
        tier: 2,
        ..*g
    }
}

/// The weight tier of metal `index` of `count`: the lower third of the stack is fine (0), the
/// middle normal (1), the upper third heavy (2).
#[must_use]
pub fn weight_tier(index: usize, count: usize) -> u8 {
    u8::try_from((index * 3 / count.max(1)).min(2)).unwrap_or(2)
}

/// CSS Color 4 OKLCH. Reduce chroma at fixed hue/lightness until inside sRGB.
/// Palette performs the published colour conversion; no custom conversion matrix.
#[allow(clippy::cast_precision_loss)]
fn generated_color(index: usize, count: usize, dark: bool) -> Color32 {
    // The lightness drifts with the position in the stack: thin lower metals are lighter, thick
    // upper metals heavier (the weight tier of the pattern follows the same position). Neighbours
    // alternate by a step of the same size as the whole drift, so they stay apart.
    let position = index as f32 / count.saturating_sub(1).max(1) as f32;
    let (middle, drift, alternate) = if dark {
        (0.74, 0.07, 0.07)
    } else {
        (0.50, 0.07, 0.07)
    };
    let lightness = middle
        + drift * (1.0 - 2.0 * position)
        + if index % 2 == 1 {
            alternate
        } else {
            -alternate
        };
    let hue = 25.0 + 360.0 * index as f32 / count.max(1) as f32;
    oklch_color(lightness, 0.18, hue)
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
                    assert!(
                        contrast(
                            luminance(
                                style.object(sc_render::ObjectRole::Ruler).stroke.color,
                                matrix
                            ),
                            background
                        ) >= 4.5,
                        "ruler dark {dark}"
                    );
                }
            }
        }
    }

    /// Adjacent metals stay apart for the two common colour-vision deficiencies. The limit is
    /// 0.04 in `OKLab`, twice the difference that is just noticeable (about 0.02), measured on the
    /// generated ramp; the lowest value found is 0.043 (6 metals, light theme, protanopia).
    #[test]
    fn adjacent_metals_stay_distinguishable_with_colour_vision_deficiency() {
        for count in [6, 10, 16] {
            for dark in [true, false] {
                let style = resolve(&catalog(count), dark, LayerScheme::Generated);
                assert_eq!(style.technologies.len(), count as usize);
                for (name, matrix) in VISION {
                    for pair in style.technologies.windows(2) {
                        let d =
                            seen_distance(pair[0].1.stroke.color, pair[1].1.stroke.color, matrix);
                        assert!(
                            d >= 0.04,
                            "{count} metals, dark {dark}, {name}: layers {} and {} are {d:.3} apart",
                            pair[0].0,
                            pair[1].0
                        );
                    }
                }
            }
        }
        // The check can fail: two equal colours are zero apart, and a ramp whose neighbours are
        // an orange and an olive of the same lightness is below the limit for deuteranopia and
        // protanopia, so the assertion above would catch such a ramp.
        let c = Color32::from_rgb(200, 100, 50);
        assert!(seen_distance(c, c, VISION[1].1) < 1e-6);
        let bad = [
            Color32::from_rgb(160, 100, 30),
            Color32::from_rgb(100, 120, 30),
            Color32::from_rgb(160, 100, 30),
        ];
        for (name, matrix) in &VISION[1..] {
            let d = bad
                .windows(2)
                .map(|w| seen_distance(w[0], w[1], *matrix))
                .fold(f32::MAX, f32::min);
            assert!(d < 0.04, "{name}: the bad ramp is {d:.3} apart");
        }
        // And the same ramp of neighbours passes for normal vision, so the control is about the
        // deficiency and not about a ramp that is bad anyway.
        assert!(seen_distance(bad[0], bad[1], VISION[0].1) > 0.04);
    }

    /// The macro colour is apart from the cell colour, the row colour, the ruler and every
    /// technology layer colour, for normal vision and the two deficiencies; the macro and the
    /// ruler are also apart from the layer ramp they are drawn over.
    #[test]
    fn macro_and_ruler_colours_are_distinguishable_from_cells_rows_and_layers() {
        use sc_render::ObjectRole;
        for count in [6, 10, 16, 32] {
            for dark in [true, false] {
                for scheme in [LayerScheme::Generated, LayerScheme::Classic] {
                    let style = resolve(&catalog(count), dark, scheme);
                    let block = style.object(ObjectRole::Block).stroke.color;
                    for (name, matrix) in VISION {
                        let mut others: Vec<(String, Color32)> = vec![
                            ("cell".into(), style.object(ObjectRole::Cell).stroke.color),
                            ("row".into(), style.object(ObjectRole::Row).stroke.color),
                        ];
                        others.extend(
                            style
                                .technologies
                                .iter()
                                .map(|(i, g)| (format!("layer {i}"), g.stroke.color)),
                        );
                        for (what, other) in &others {
                            let d = seen_distance(block, *other, matrix);
                            assert!(
                                d >= 0.04,
                                "macro vs {what}: {count} metals, dark {dark}, {scheme:?}, {name}: {d:.3}"
                            );
                        }
                        assert!(
                            seen_contrast(block, style.background, matrix) >= 3.0,
                            "macro on the canvas: {count} metals, dark {dark}, {scheme:?}, {name}"
                        );
                        let ruler = style.object(ObjectRole::Ruler).stroke.color;
                        for (i, g) in &style.technologies {
                            let d = seen_distance(ruler, g.stroke.color, matrix);
                            assert!(
                                d >= 0.04,
                                "ruler vs layer {i}: {count} metals, dark {dark}, {scheme:?}, {name}: {d:.3}"
                            );
                        }
                    }
                    // The fill is the canvas colour at full alpha.
                    let g = style.object(ObjectRole::Block);
                    assert_eq!(g.fill, style.background);
                    assert_eq!(g.fill.a(), 255);
                }
            }
        }
    }

    /// The I/O cell colour is the macro style in a colour of its own: apart from the macro
    /// colour (so a pad ring and the macros inside it differ), the cell, the row, the ruler and
    /// every technology layer colour, for normal vision and the two deficiencies, at a contrast
    /// of at least 3 on the canvas; the fill is the canvas colour at full alpha, with the dense
    /// dots of a macro and its 1.5 point outline.
    #[test]
    fn io_cell_colour_is_apart_from_macros_cells_rows_the_ruler_and_layers() {
        use sc_render::ObjectRole;
        for count in [6, 10, 16, 32] {
            for dark in [true, false] {
                for scheme in [LayerScheme::Generated, LayerScheme::Classic] {
                    let style = resolve(&catalog(count), dark, scheme);
                    let io = style.object(ObjectRole::Io);
                    let mut others: Vec<(String, Color32)> = vec![
                        ("macro".into(), style.object(ObjectRole::Block).stroke.color),
                        ("cell".into(), style.object(ObjectRole::Cell).stroke.color),
                        ("row".into(), style.object(ObjectRole::Row).stroke.color),
                        ("ruler".into(), style.object(ObjectRole::Ruler).stroke.color),
                        (
                            "I/O pins".into(),
                            style
                                .object(placement_role(sc_tiles::Kind::IoPins))
                                .stroke
                                .color,
                        ),
                        (
                            "pins".into(),
                            style
                                .object(placement_role(sc_tiles::Kind::Pins))
                                .stroke
                                .color,
                        ),
                    ];
                    others.extend(
                        style
                            .technologies
                            .iter()
                            .map(|(i, g)| (format!("layer {i}"), g.stroke.color)),
                    );
                    for (name, matrix) in VISION {
                        for (what, other) in &others {
                            let d = seen_distance(io.stroke.color, *other, matrix);
                            assert!(
                                d >= 0.04,
                                "I/O cell vs {what}: {count} metals, dark {dark}, {scheme:?}, {name}: {d:.3}"
                            );
                        }
                        assert!(
                            seen_contrast(io.stroke.color, style.background, matrix) >= 3.0,
                            "I/O cell on the canvas: {count} metals, dark {dark}, {scheme:?}, {name}"
                        );
                    }
                    let block = style.object(ObjectRole::Block);
                    assert_eq!(io.fill, style.background);
                    assert_eq!(io.fill.a(), 255);
                    assert_eq!(io.pattern, block.pattern);
                    assert_eq!(io.stroke.width, block.stroke.width);
                    assert_ne!(io.stroke.color, block.stroke.color);
                }
            }
        }
    }

    /// The overlay series colours stay apart inside their series (0.04 in `OKLab`, the limit of
    /// the layer ramp) for normal vision and both deficiencies, and read on the canvas of the
    /// generated scheme and of the classic one.
    #[test]
    fn overlay_series_stay_distinguishable_with_colour_vision_deficiency() {
        for dark in [true, false] {
            let t = overlay_tokens(dark);
            let backs = [LayerScheme::Generated, LayerScheme::Classic]
                .map(|scheme| (scheme, resolve(&catalog(6), dark, scheme).background));
            for (series, colors) in [
                ("nets", t.nets.to_vec()),
                ("timing", t.timing.to_vec()),
                ("drc", t.drc.to_vec()),
                ("arrival", t.arrival.to_vec()),
                ("hier", t.hier.to_vec()),
                ("heat", t.heat.to_vec()),
            ] {
                for (name, matrix) in VISION {
                    for (i, a) in colors.iter().enumerate() {
                        for (scheme, back) in backs {
                            assert!(
                                seen_contrast(*a, back, matrix) >= 3.0,
                                "{series}[{i}] on the {scheme:?} canvas, dark {dark}, {name}"
                            );
                        }
                        for (j, b) in colors.iter().enumerate().skip(i + 1) {
                            let d = seen_distance(*a, *b, matrix);
                            assert!(
                                d >= 0.04,
                                "{series}[{i}] and [{j}], dark {dark}, {name}: {d:.3}"
                            );
                        }
                    }
                }
            }
        }
        // The check can fail: the pink and the lilac of the first draft of the net colours are
        // 0.016 apart for deuteranopia.
        let (a, b) = (
            Color32::from_rgb(233, 148, 237),
            Color32::from_rgb(190, 180, 245),
        );
        assert!(seen_distance(a, b, VISION[2].1) < 0.04);
    }

    /// The arrival scale rises in lightness from the early stop to the late one in both themes,
    /// keeps the stops of the design in the dark theme, and blends at its ends and middle.
    #[test]
    fn the_arrival_scale_rises_in_lightness_and_the_dark_stops_are_the_design_ones() {
        let light = |c: Color32| luminance_of(c);
        for dark in [true, false] {
            let a = overlay_tokens(dark).arrival;
            assert!(
                light(a[0]) < light(a[1]) && light(a[1]) < light(a[2]),
                "dark {dark}"
            );
            assert_eq!(arrival_color(&a, 0.0), a[0]);
            assert_eq!(arrival_color(&a, 0.5), a[1]);
            assert_eq!(arrival_color(&a, 1.0), a[2]);
            assert_eq!(arrival_color(&a, f32::NAN), a[0]);
            assert_eq!(arrival_color(&a, 7.0), a[2]);
        }
        assert_eq!(
            overlay_tokens(true).arrival,
            [
                Color32::from_rgb(61, 123, 217),
                Color32::from_rgb(70, 198, 184),
                Color32::from_rgb(232, 224, 106)
            ]
        );
        // A quarter of the way is the blend of the first two stops, as the design computes it.
        let q = arrival_color(&overlay_tokens(true).arrival, 0.25);
        assert_eq!(q, Color32::from_rgb(66, 161, 201));
    }

    /// The overlay series are apart (0.02 in `OKLab`, half the limit of the layer ramp: an overlay
    /// has a halo and a shape of its own) from every technology layer colour of the generated
    /// scheme they are drawn over, for normal vision, in both themes.
    #[test]
    fn overlay_series_are_apart_from_the_layers_they_draw_over() {
        for dark in [true, false] {
            let t = overlay_tokens(dark);
            let series: Vec<(String, Color32)> = [
                ("net", t.nets.to_vec()),
                ("timing", t.timing.to_vec()),
                ("drc", t.drc.to_vec()),
                ("arrival", t.arrival.to_vec()),
                ("hier", t.hier.to_vec()),
                ("heat", t.heat.to_vec()),
            ]
            .into_iter()
            .flat_map(|(n, v)| {
                v.into_iter()
                    .enumerate()
                    .map(move |(i, c)| (format!("{n}[{i}]"), c))
            })
            .collect();
            let mut bad = Vec::new();
            for count in [6, 16] {
                for scheme in [LayerScheme::Generated] {
                    let style = resolve(&catalog(count), dark, scheme);
                    for (name, matrix) in &VISION[..1] {
                        for (what, color) in &series {
                            for (layer, g) in &style.technologies {
                                let d = seen_distance(*color, g.stroke.color, *matrix);
                                if d < 0.02 {
                                    bad.push(format!(
                                        "{what} vs layer {layer}: {count} metals, dark {dark}, {scheme:?}, {name}: {d:.3}"
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            assert!(bad.is_empty(), "{} collisions: {bad:#?}", bad.len());
        }
    }

    /// The use and the overflow hue of the route map stay apart (0.04 in `OKLab`) for normal
    /// vision and the two common deficiencies, in both themes.
    #[test]
    fn the_heat_hues_stay_apart_under_every_vision_model() {
        for dark in [true, false] {
            let h = overlay_tokens(dark).heat;
            for (name, matrix) in VISION {
                let d = seen_distance(h[0], h[1], matrix);
                assert!(d >= 0.04, "dark {dark}, {name}: {d:.3}");
            }
        }
        // The check can fail: two hues of one family are not apart.
        let a = Color32::from_rgb(100, 165, 245);
        let b = Color32::from_rgb(100, 175, 245);
        assert!(VISION.iter().any(|(_, m)| seen_distance(a, b, *m) < 0.04));
    }

    /// The layout under the route map is dimmed as under the clock tree layer (`LAYOUT_DIM`), and
    /// the use and the overflow hue read against the dimmed layout (the cell, the macro and the
    /// metals of both schemes) with a contrast of 1.4 for normal vision and both deficiencies. The
    /// canvas has a dark and a light look, so these two are the four themes. Undimmed, the hues
    /// do not.
    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the mix is clamped to 0..=255"
    )]
    fn the_heat_hues_stand_out_against_the_dimmed_layout() {
        use crate::kit::overlay::heat::{COOL_ALPHA, WARM_BASE_ALPHA, WARM_SPAN_ALPHA, over_back};
        use sc_render::ObjectRole;
        let dim = crate::ctree::tilelayer::LAYOUT_DIM;
        let over = |layout: Color32, back: Color32, dim: f32| {
            let b = back.gamma_multiply(dim).to_srgba_unmultiplied();
            let a = f32::from(b[3]) / 255.0;
            let mix = |l: u8, k: u8| {
                let v = (f32::from(l) * (1.0 - a) + f32::from(k) * a)
                    .round()
                    .clamp(0.0, 255.0);
                v as u8
            };
            Color32::from_rgb(
                mix(layout.r(), b[0]),
                mix(layout.g(), b[1]),
                mix(layout.b(), b[2]),
            )
        };
        let mut least = [f32::MAX; 2];
        for dark in [true, false] {
            let h = overlay_tokens(dark).heat;
            for scheme in [LayerScheme::Generated, LayerScheme::Classic] {
                let style = resolve(&catalog(6), dark, scheme);
                let mut layout: Vec<(String, Color32)> = vec![
                    ("cell".into(), style.object(ObjectRole::Cell).stroke.color),
                    ("cell fill".into(), style.object(ObjectRole::Cell).fill),
                    ("block".into(), style.object(ObjectRole::Block).fill),
                ];
                layout.extend(
                    style
                        .technologies
                        .iter()
                        .map(|(i, g)| (format!("layer {i}"), g.stroke.color)),
                );
                for (what, color) in &layout {
                    for (name, matrix) in VISION {
                        for (k, hue) in h.iter().enumerate() {
                            let dimmed =
                                seen_contrast(*hue, over(*color, style.background, dim), matrix);
                            let plain =
                                seen_contrast(*hue, over(*color, style.background, 0.0), matrix);
                            least[0] = least[0].min(plain);
                            least[1] = least[1].min(dimmed);
                            assert!(
                                dimmed >= 1.4,
                                "heat[{k}] on the dimmed {what}, dark {dark}, {scheme:?}, {name}: {dimmed:.2}"
                            );
                        }
                        // The cells as drawn over the dimmed layout: the use turns at full use
                        // (the last cool step and the first warm one are apart) and the strongest
                        // warm step stands out from the layout.
                        let under = over(*color, style.background, dim);
                        let cool_end = over_back(h[0], COOL_ALPHA, under);
                        let warm_start = over_back(h[1], WARM_BASE_ALPHA, under);
                        let warm_top = over_back(h[1], WARM_BASE_ALPHA + WARM_SPAN_ALPHA, under);
                        let turn = seen_distance(cool_end, warm_start, matrix);
                        assert!(
                            turn >= 0.04,
                            "the use turn on the dimmed {what}, dark {dark}, {scheme:?}, {name}: {turn:.3}"
                        );
                        let top = seen_contrast(warm_top, under, matrix);
                        assert!(
                            top >= 1.4,
                            "the strongest use on the dimmed {what}, dark {dark}, {scheme:?}, {name}: {top:.2}"
                        );
                    }
                }
            }
        }
        // The check can fail: undimmed, the hues sit closer to the layout than the limit.
        assert!(least[0] < 1.4 && least[1] >= 1.4, "{least:?}");
    }

    /// The short rule is an error colour: red in both themes (OKLCH hue 15 to 35 degrees), so a
    /// rule does not change meaning with the theme.
    #[test]
    fn the_short_rule_stays_in_the_red_hue_range() {
        for dark in [true, false] {
            let c = overlay_tokens(dark).drc[0];
            let lch = Oklch::from_color_unclamped(Srgb::new(
                f32::from(c.r()) / 255.0,
                f32::from(c.g()) / 255.0,
                f32::from(c.b()) / 255.0,
            ));
            let hue = lch.hue.into_positive_degrees();
            assert!((15.0..=35.0).contains(&hue), "dark {dark}: hue {hue:.1}");
            assert!(lch.chroma > 0.15, "dark {dark}: chroma {:.3}", lch.chroma);
        }
        // The check can fail: the brown of the first draft is at a hue above the range.
        let brown = Color32::from_rgb(134, 49, 9);
        let lch = Oklch::from_color_unclamped(Srgb::new(
            f32::from(brown.r()) / 255.0,
            f32::from(brown.g()) / 255.0,
            f32::from(brown.b()) / 255.0,
        ));
        assert!(!(15.0..=35.0).contains(&lch.hue.into_positive_degrees()));
    }

    /// The rule colours of the design rule check are apart (0.04 in `OKLab`) from the net
    /// colours, the path colours and the cell outline they are drawn next to.
    #[test]
    fn rule_colours_are_apart_from_the_other_overlay_series() {
        use sc_render::ObjectRole;
        for dark in [true, false] {
            let t = overlay_tokens(dark);
            let mut bad = Vec::new();
            for scheme in [LayerScheme::Generated, LayerScheme::Classic] {
                let style = resolve(&catalog(6), dark, scheme);
                let mut others: Vec<(String, Color32)> = t
                    .nets
                    .iter()
                    .enumerate()
                    .map(|(i, c)| (format!("net[{i}]"), *c))
                    .chain(
                        t.timing
                            .iter()
                            .enumerate()
                            .map(|(i, c)| (format!("timing[{i}]"), *c)),
                    )
                    .collect();
                // The hierarchy is drawn in the cell outline of the layout style.
                others.push((
                    "cell".to_owned(),
                    style.object(ObjectRole::Cell).stroke.color,
                ));
                for (name, matrix) in VISION {
                    for (i, rule) in t.drc.iter().enumerate() {
                        for (what, other) in &others {
                            let d = seen_distance(*rule, *other, matrix);
                            if d < 0.04 {
                                bad.push(format!(
                                    "drc[{i}] vs {what}: dark {dark}, {scheme:?}, {name}: {d:.3}"
                                ));
                            }
                        }
                    }
                }
            }
            assert!(bad.is_empty(), "{} collisions: {bad:#?}", bad.len());
        }
    }

    /// The overlay style is the roles of the layout style and the series of the theme.
    #[test]
    fn overlay_style_takes_the_roles_of_the_layout_style() {
        let ctx = Context::default();
        let style = overlay_style(&ctx);
        let layout = sc_render::style_for(&ctx);
        assert_eq!(
            style.highlight,
            layout.object(sc_render::ObjectRole::Highlight).stroke.color
        );
        assert_eq!(style.back, layout.background);
        assert_eq!(
            style.series,
            overlay_tokens(ctx.style_of(ctx.theme()).visuals.dark_mode)
        );
    }

    #[test]
    fn obstructions_are_a_sparse_hatch_with_no_fill_in_the_layer_colour() {
        for dark in [true, false] {
            for scheme in [LayerScheme::Generated, LayerScheme::Classic] {
                let style = resolve(&catalog(8), dark, scheme);
                // The token of the theme, bounded on both sides: visible (a quarter) and
                // faint (under half).
                let token = if dark {
                    OBSTRUCTION_HATCH_ALPHA_DARK
                } else {
                    OBSTRUCTION_HATCH_ALPHA_LIGHT
                };
                assert!((style.obstruction_alpha - token).abs() < 1e-6);
                assert!((0.2..=0.4).contains(&token), "{dark}: {token}");
                for (_, g) in &style.technologies {
                    let o = obstruction_style(g, style.obstruction_alpha);
                    // The outline is the layer colour, there is no fill, the pattern is a cross
                    // at the alpha of the token with the widest spacing.
                    assert_eq!(o.stroke, g.stroke);
                    assert_eq!(o.fill, Color32::TRANSPARENT);
                    assert_eq!(o.pattern, FillPattern::Cross);
                    assert_eq!(o.tier, 2);
                    let a = o.pattern_color.a();
                    assert!(
                        (50..=100).contains(&a),
                        "alpha {a} of {:?}",
                        o.pattern_color
                    );
                    assert!(!o.cut);
                }
            }
        }
    }

    /// Prints the distances of the table on the design page.
    #[test]
    #[ignore = "prints numbers for the design page"]
    fn print_adjacent_distances() {
        for count in [6, 10, 16] {
            let mut worst = [f32::MAX; 3];
            for dark in [true, false] {
                let style = resolve(&catalog(count), dark, LayerScheme::Generated);
                for (k, (_, m)) in VISION.iter().enumerate() {
                    for w in style.technologies.windows(2) {
                        worst[k] = worst[k].min(seen_distance(
                            w[0].1.stroke.color,
                            w[1].1.stroke.color,
                            *m,
                        ));
                    }
                }
            }
            eprintln!(
                "{count} metals: normal {:.3} protanopia {:.3} deuteranopia {:.3}",
                worst[0], worst[1], worst[2]
            );
        }
    }

    #[test]
    fn dense_dots_replace_the_pattern_of_the_chosen_layers_only_and_never_of_a_cut() {
        let mut layers = catalog(3);
        layers.push(TechnologyLayer {
            id: 10,
            name: "via".into(),
            kind: TechnologyLayerKind::Cut,
            direction: None,
            stack_order: 10,
            lower_routing_layer: Some(2),
            content: LayerContent::SourceGeometry,
        });
        let style = resolve(&layers, true, LayerScheme::Generated);
        let mut tech = style.technologies.clone();
        with_dense_dots(&mut tech, &[1u16, 10].into());
        let get = |id: u32| tech.iter().find(|t| t.0 == id).unwrap().1;
        assert_eq!(get(1).pattern, FillPattern::DotsDense);
        assert_eq!(get(1).stroke, style.technology(1).stroke);
        assert_eq!(get(1).fill, style.technology(1).fill);
        assert_eq!(get(0).pattern, style.technology(0).pattern);
        assert_eq!(get(10).pattern, FillPattern::None);
    }

    #[test]
    fn opacity_scales_the_fill_and_pattern_of_the_chosen_layers_from_the_default() {
        let style = resolve(&catalog(3), true, LayerScheme::Generated);
        let alpha = |c: Color32| c.to_srgba_unmultiplied()[3];
        let base = style.technology(1);
        assert!(alpha(base.fill) > 0 && alpha(base.fill) < 255, "{base:?}");
        let mut tech = style.technologies.clone();
        // The default opacity changes nothing; half of it halves the alpha; the outline stays.
        with_opacity(&mut tech, &[(0u16, default_opacity(false)), (1, 35)].into());
        let get = |id: u32| tech.iter().find(|t| t.0 == id).unwrap().1;
        assert_eq!(get(0).fill, style.technology(0).fill);
        let half = f32::from(alpha(base.fill)) / 2.0;
        assert!((f32::from(alpha(get(1).fill)) - half).abs() <= 1.0);
        assert_eq!(get(1).stroke, base.stroke);
        // A layer the table does not name is untouched.
        assert_eq!(get(2).fill, style.technology(2).fill);
        // Above the default the alpha rises and stays below the limit.
        let mut tech = style.technologies.clone();
        with_opacity(&mut tech, &[(1u16, 100)].into());
        let up = tech.iter().find(|t| t.0 == 1).unwrap().1;
        assert!(alpha(up.fill) > alpha(base.fill));
    }

    #[test]
    fn the_lightness_tiers_follow_the_position_in_the_stack() {
        // Three tiers by position, lower lighter: fine lower, heavy upper.
        assert_eq!(
            (0..9).map(|i| weight_tier(i, 9)).collect::<Vec<_>>(),
            [0, 0, 0, 1, 1, 1, 2, 2, 2]
        );
        assert_eq!(weight_tier(0, 1), 0);
        let style = resolve(&catalog(9), true, LayerScheme::Generated);
        assert_eq!(style.technology(0).tier, 0);
        assert_eq!(style.technology(8).tier, 2);
        // The lower metals are lighter than the upper ones (mean over each tier, in OKLab L).
        let lightness = |id: u32| {
            let c = style.technology(id).stroke.color;
            let lab: palette::Oklab = palette::Oklab::from_color_unclamped(Srgb::new(
                f32::from(c.r()) / 255.0,
                f32::from(c.g()) / 255.0,
                f32::from(c.b()) / 255.0,
            ));
            lab.l
        };
        let low: f32 = (0..3).map(lightness).sum::<f32>() / 3.0;
        let high: f32 = (6..9).map(lightness).sum::<f32>() / 3.0;
        assert!(low > high + 0.08, "{low} {high}");
    }

    #[test]
    fn the_pattern_follows_the_direction_and_the_kind_of_the_layer() {
        let mut layers = catalog(4);
        layers.push(TechnologyLayer {
            id: 10,
            name: "via".into(),
            kind: TechnologyLayerKind::Cut,
            direction: None,
            stack_order: 10,
            lower_routing_layer: Some(3),
            content: LayerContent::SourceGeometry,
        });
        layers.push(TechnologyLayer {
            id: 11,
            name: "nwell".into(),
            kind: TechnologyLayerKind::Masterslice,
            direction: None,
            stack_order: 11,
            lower_routing_layer: None,
            content: LayerContent::SourceGeometry,
        });
        for dark in [true, false] {
            let style = resolve(&layers, dark, LayerScheme::Generated);
            // Horizontal metals (0, 2) and vertical metals (1, 3) have patterns of different
            // directions, the same within each direction.
            assert_eq!(style.technology(0).pattern, FillPattern::Diagonal);
            assert_eq!(style.technology(2).pattern, FillPattern::Diagonal);
            assert_eq!(style.technology(1).pattern, FillPattern::ReverseDiagonal);
            assert_eq!(style.technology(3).pattern, FillPattern::ReverseDiagonal);
            // A cut takes the hue of the metal below, has no fill and no pattern, and is drawn
            // as an outline with a cross.
            let cut = style.technology(10);
            assert!(cut.cut);
            assert_eq!(cut.stroke, style.technology(3).stroke);
            assert_eq!(cut.fill, Color32::TRANSPARENT);
            assert_eq!(cut.pattern, FillPattern::None);
            // A device layer is muted: dots, a faint fill, and not a metal hue.
            let device = style.technology(11);
            assert_eq!(device.pattern, FillPattern::Dots);
            assert!(!device.cut);
            assert!((0..4).all(|m| style.technology(m).stroke != device.stroke));
        }
        // The fills are translucent and the outlines opaque.
        let style = resolve(&layers, true, LayerScheme::Generated);
        let metal = style.technology(0);
        assert!(
            metal.fill.a() > 0 && metal.fill.a() < 80,
            "{:?}",
            metal.fill
        );
        assert_eq!(metal.stroke.color.a(), 255);
    }

    /// The lines of non-test code that hold a colour literal: any `Color32` constant but
    /// `TRANSPARENT`, any `Color32::from_*` constructor, or `rgb(`. The code ends at the first
    /// `#[cfg(test)]` that is followed by a `mod` item (not at one that guards a `use`).
    fn colour_literals(text: &str) -> Vec<(usize, String)> {
        let lines: Vec<&str> = text.lines().collect();
        let mut end = lines.len();
        for (n, line) in lines.iter().enumerate() {
            if line.trim() == "#[cfg(test)]" {
                let next = lines[n + 1..]
                    .iter()
                    .find(|l| !l.trim_start().starts_with("#["))
                    .map_or("", |l| l.trim_start());
                if next.starts_with("mod ") {
                    end = n;
                    break;
                }
            }
        }
        let mut found = Vec::new();
        for (n, line) in lines[..end].iter().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            for tail in code.split("Color32::").skip(1) {
                let ident: String = tail
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                let constant = ident.chars().next().is_some_and(char::is_uppercase);
                if (constant && ident != "TRANSPARENT") || ident.starts_with("from_") {
                    found.push((n + 1, format!("Color32::{ident}")));
                }
            }
            if code.contains("rgb(") && !code.contains("Color32::") {
                found.push((n + 1, "rgb(".to_owned()));
            }
        }
        found
    }

    #[test]
    fn the_scan_for_colour_literals_sees_code_after_a_cfg_test_use_and_skips_test_modules() {
        let planted = "use a;\n#[cfg(test)]\nuse b;\nfn f() {\n    let c = Color32::from_rgb(1, 2, 3);\n    let d = Color32::WHITE; // a comment\n    let e = Color32::TRANSPARENT;\n}\n#[cfg(test)]\nmod tests {\n    fn g() { Color32::RED; }\n}\n";
        let found = colour_literals(planted);
        assert_eq!(
            found,
            [
                (5, "Color32::from_rgb".to_owned()),
                (6, "Color32::WHITE".to_owned())
            ]
        );
        // A literal only in a comment or a test module is not found.
        assert_eq!(
            colour_literals("// Color32::RED\n#[cfg(test)]\n#[allow(x)]\nmod t { Color32::RED }\n")
                .len(),
            0
        );
    }

    /// The canvas, the tile renderer and its shader, the layer panel, the open dialog and the
    /// renderer's patterns hold no colour of their own: every colour is a token of `view_style`
    /// or of the style of `sc-render`. Not scanned: `app.rs` (the application icon, the window
    /// shadow and the shell chrome, which are not layout colours), the token tables themselves,
    /// and the mask pixels of the pattern textures in `fill_pattern.rs`.
    #[test]
    fn no_colour_literals_outside_the_token_tables() {
        let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let root = std::path::Path::new(&manifest);
        let checked = [
            "src/canvas.rs",
            "src/panels.rs",
            "src/open.rs",
            "src/tiles/gpu.rs",
            "src/tiles/mod.rs",
            "src/tiles/shader.wgsl",
            "src/preview.rs",
            "../sc-render/src/pattern_math.rs",
            "../sc-render/src/viewport.rs",
            "../sc-render/src/lib.rs",
        ];
        // Every file of the kit, not a list that a new file can miss.
        let mut kit: Vec<String> = std::fs::read_dir(root.join("src/kit"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.to_ascii_lowercase().ends_with(".rs"))
            .map(|n| format!("src/kit/{n}"))
            .collect();
        kit.sort();
        assert!(kit.len() >= 8, "the kit files were not found: {kit:?}");
        let checked: Vec<String> = checked
            .iter()
            .map(|f| (*f).to_owned())
            .filter(|f| !f.starts_with("src/kit/"))
            .chain(kit)
            .collect();
        for file in &checked {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let found = colour_literals(&text);
            assert!(found.is_empty(), "{file}: colour literals {found:?}");
            if std::path::Path::new(file.as_str())
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("wgsl"))
            {
                // No colour constants in the shader: every colour is a uniform.
                assert!(!text.contains("vec4<f32>(1.0,") && !text.contains("vec3<f32>(1.0,"));
            }
        }
        // The check can fail: the token table itself has literals.
        let tokens = std::fs::read_to_string(root.join("src/view_style.rs")).unwrap();
        assert_ne!(colour_literals(&tokens).len(), 0);
    }
}
