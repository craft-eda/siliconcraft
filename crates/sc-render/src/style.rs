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
    /// A solid pattern fill: the whole rectangle in the pattern colour.
    Solid,
    /// Dots at the densest spacing; also the usual look of a solid layer fill, so labels on top
    /// stay readable.
    DotsDense,
    /// Dots at a sparse spacing.
    DotsSparse,
    /// Forward and backward diagonals together.
    DiagonalCross,
}

impl FillPattern {
    /// Every pattern, in the order of the numbers the renderers use.
    pub const ALL: [FillPattern; 11] = [
        FillPattern::None,
        FillPattern::Horizontal,
        FillPattern::Vertical,
        FillPattern::Diagonal,
        FillPattern::ReverseDiagonal,
        FillPattern::Dots,
        FillPattern::Cross,
        FillPattern::Solid,
        FillPattern::DotsDense,
        FillPattern::DotsSparse,
        FillPattern::DiagonalCross,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometryStyle {
    pub stroke: Stroke,
    pub fill: Color32,
    pub pattern: FillPattern,
    pub pattern_color: Color32,
    pub cut: bool,
    /// The weight of the pattern lines: 0 fine and thin, 1 normal, 2 heavy and wide. Lower
    /// metals of a stack are fine, upper metals heavy.
    pub tier: u8,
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
            tier: 1,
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
    /// The net or object that an action drew attention to (not the selection).
    Highlight,
    /// A condition that needs attention, such as a lost connection.
    Alert,
    /// A measuring ruler on the canvas.
    Ruler,
    /// A macro: a block master, drawn opaque with the signature colour.
    Block,
    /// An I/O cell (a pad or a corner of the I/O ring): the macro style in a colour of its own.
    Io,
}

/// The number of object roles.
pub const ROLES: usize = 21;

#[derive(Clone, Debug)]
pub struct RenderStyle {
    pub background: Color32,
    pub objects: [GeometryStyle; ROLES],
    pub technologies: Vec<(u32, GeometryStyle)>,
    pub unknown: GeometryStyle,
    /// The alpha of the hatch of an obstruction of a technology layer: faint, but visible.
    pub obstruction_alpha: f32,
    /// Reserved separate roles for quantitative maps, never selected geometry.
    pub continuous: [Color32; 3],
}

impl RenderStyle {
    #[must_use]
    pub fn neutral(visuals: &egui::Visuals) -> Self {
        let neutral = GeometryStyle::outline(visuals.text_color());
        Self {
            background: visuals.extreme_bg_color,
            objects: [neutral; ROLES],
            technologies: Vec::new(),
            unknown: neutral,
            obstruction_alpha: 0.25,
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
}

pub fn install_style(ctx: &Context, style: Arc<RenderStyle>) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("layout-render-style"), style));
}

#[must_use]
pub fn style_for(ctx: &Context) -> Arc<RenderStyle> {
    ctx.data(|data| data.get_temp(egui::Id::unique("layout-render-style")))
        .unwrap_or_else(|| Arc::new(RenderStyle::neutral(&ctx.style_of(ctx.theme()).visuals)))
}
