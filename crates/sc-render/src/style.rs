//! Presentation roles supplied by the workstation, independent of scene identity.
use egui::{Color32, Context, Stroke};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FillPattern {
    #[default]
    None,
    Horizontal,
    Vertical,
    Diagonal,
    ReverseDiagonal,
    Dots,
    Cross,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometryStyle {
    pub stroke: Stroke,
    pub fill: Color32,
    pub pattern: FillPattern,
    pub pattern_color: Color32,
    pub cut: bool,
}

impl GeometryStyle {
    #[must_use]
    pub fn outline(color: Color32) -> Self {
        Self {
            stroke: Stroke::new(1.0, color),
            fill: Color32::TRANSPARENT,
            pattern: FillPattern::None,
            pattern_color: color,
            cut: false,
        }
    }
}

/// Object roles also cover the explicit illustrative sample.
#[derive(Clone, Copy, Debug)]
pub enum ObjectRole {
    Cell,
    Macro,
    Die,
    Core,
    Row,
    Voltage,
    Bound,
    Region,
    Hard,
    Soft,
    Partial,
    Route,
    Selection,
    Text,
    Logical,
    Timing,
}

#[derive(Clone, Debug)]
pub struct RenderStyle {
    pub background: Color32,
    pub objects: [GeometryStyle; 16],
    pub technologies: Vec<(u32, GeometryStyle)>,
    pub unknown: GeometryStyle,
    /// Reserved separate roles for quantitative maps, never selected geometry.
    pub continuous: [Color32; 3],
}

impl RenderStyle {
    #[must_use]
    pub fn neutral(visuals: &egui::Visuals) -> Self {
        let neutral = GeometryStyle::outline(visuals.text_color());
        Self {
            background: visuals.extreme_bg_color,
            objects: [neutral; 16],
            technologies: Vec::new(),
            unknown: neutral,
            continuous: [
                visuals.faint_bg_color,
                visuals.widgets.inactive.bg_fill,
                visuals.text_color(),
            ],
        }
    }
    #[must_use]
    pub fn object(&self, role: ObjectRole) -> GeometryStyle {
        self.objects[role as usize]
    }
    #[must_use]
    pub fn technology(&self, id: u32) -> GeometryStyle {
        self.technologies
            .binary_search_by_key(&id, |(id, _)| *id)
            .map_or(self.unknown, |index| self.technologies[index].1)
    }
    #[cfg(unix)]
    #[must_use]
    pub fn category(&self, layer: sc_view::request::LayerKind) -> GeometryStyle {
        use sc_view::request::LayerKind;
        self.object(match layer {
            LayerKind::Die => ObjectRole::Die,
            LayerKind::Core => ObjectRole::Core,
            LayerKind::Rows => ObjectRole::Row,
            LayerKind::Instances => ObjectRole::Cell,
            LayerKind::Blockages => ObjectRole::Bound,
            LayerKind::Labels => ObjectRole::Text,
            LayerKind::LogicalConnections => ObjectRole::Logical,
            _ => ObjectRole::Macro,
        })
    }
}

pub fn install_style(ctx: &Context, style: Arc<RenderStyle>) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("layout-render-style"), style));
}

#[must_use]
pub fn style_for(ctx: &Context) -> Arc<RenderStyle> {
    ctx.data(|data| data.get_temp(egui::Id::unique("layout-render-style")))
        .unwrap_or_else(|| Arc::new(RenderStyle::neutral(&ctx.style_of(ctx.theme()).visuals)))
}

#[cfg(test)]
pub(crate) mod test_tokens {
    use super::*;
    pub const CELL: Color32 = Color32::from_rgb(210, 140, 240);
    pub const MACRO: Color32 = Color32::CYAN;
    pub const DIE: Color32 = Color32::from_gray(128);
    pub const CORE: Color32 = DIE;
    pub const ROW: Color32 = Color32::from_rgb(136, 68, 68);
    pub const BOUND: Color32 = Color32::YELLOW;
    pub const SELECTED: Color32 = Color32::from_rgb(240, 106, 82);
    pub fn context() -> Context {
        let ctx = Context::default();
        let mut style = RenderStyle::neutral(&egui::Visuals::dark());
        for (role, color) in [
            (ObjectRole::Cell, CELL),
            (ObjectRole::Macro, MACRO),
            (ObjectRole::Die, DIE),
            (ObjectRole::Core, CORE),
            (ObjectRole::Row, ROW),
            (ObjectRole::Bound, BOUND),
            (ObjectRole::Selection, SELECTED),
        ] {
            style.objects[role as usize] = GeometryStyle::outline(color);
        }
        style.unknown = GeometryStyle::outline(MACRO);
        install_style(&ctx, Arc::new(style));
        ctx
    }
}
