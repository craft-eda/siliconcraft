//! wgpu drawing through egui-wgpu paint callbacks.
//!
//! One instance buffer per vector tile layer and one texture per raster tile layer, uploaded
//! once. A raster texture keeps the 4-bit levels of the tile, two samples a byte (`R8Uint`), and
//! the shader unpacks and filters them. The camera is a uniform per draw: the tile origin minus the camera centre is computed
//! in f64 on the CPU, the rectangles are f32 relative to their tile origin.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    reason = "buffer sizes, tile counts and pixel rectangles between bounded integers and f32"
)]

use bytemuck::{Pod, Zeroable};
use egui_wgpu::wgpu;
use egui_wgpu::wgpu::util::DeviceExt;
use egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor};
use sc_tiles::{Feature, Kind, Layer, RASTER, Raster, Tile, TileId, World};

use super::{Draw, GpuWork, Residency, Upload, instance_rect};

/// The drawable kinds in paint order. Every technology layer of a kind is drawn as one.
pub const ORDER: [Kind; SLOTS] = [
    Kind::Rows,
    Kind::Blockages,
    Kind::Macros,
    Kind::Instances,
    Kind::Pins,
    Kind::IoPins,
    Kind::Obstructions,
    Kind::Wires,
    Kind::SpecialWires,
    Kind::Vias,
    Kind::SpecialVias,
    Kind::ViaBelow,
    Kind::SpecialViaBelow,
    Kind::ViaAbove,
    Kind::SpecialViaAbove,
    Kind::IoCells,
];

/// The number of drawn kinds.
pub const SLOTS: usize = 16;

/// The slots in paint order. The obstructions of a layer are painted before its pins, so a pin is
/// never under the hatch of an obstruction of its own layer. The enclosures of a via are painted
/// before its cut, so the cut is on
/// top of the metal patch it sits in. They are in the blob of the cut layer, so they are painted
/// with that group (between the metal below and the metal above, `group_rank`), not with the
/// draws of the metal they are coloured like.
pub const PAINT: [usize; SLOTS] = [0, 1, 2, 15, 3, 6, 4, 5, 7, 8, 11, 12, 13, 14, 9, 10];

/// The vectors and the raster of one kind in a tile, the technology layers of the kind merged.
fn of_kind(tile: &Tile, rasters: &[(Layer, Raster)], kind: Kind) -> (Vec<Feature>, Option<Raster>) {
    let mut feats = Vec::new();
    for (l, f) in &tile.vectors {
        if l.kind == kind {
            feats.extend_from_slice(f);
        }
    }
    let mut raster: Option<Raster> = None;
    for (l, r) in rasters {
        if l.kind != kind {
            continue;
        }
        match &mut raster {
            None => raster = Some(r.clone()),
            Some(m) => m.max_assign(r),
        }
    }
    (feats, raster)
}

/// How one layer is drawn, all colours straight RGBA from the tokens of the active scheme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerStyle {
    /// The outline (and the cross of a cut, and the colour of a raster).
    pub stroke: [f32; 4],
    /// The fill of a rectangle.
    pub fill: [f32; 4],
    /// The colour of the pattern.
    pub pattern_color: [f32; 4],
    /// The pattern, as [`sc_render::FillPattern::ALL`] numbers it.
    pub pattern: u32,
    /// A cut: outline and cross, no fill and no pattern.
    pub cut: bool,
    /// The weight of the pattern lines: 0 fine, 1 normal, 2 heavy.
    pub tier: u32,
    /// Gain of the coverage of a raster.
    pub boost: f32,
    /// The width of the outline of a rectangle in points; 0 is one physical pixel.
    pub outline: f32,
}

impl LayerStyle {
    /// The width of the outline in physical pixels at `ppp` pixels per point: the width in
    /// points, or one pixel when the style gives none.
    #[must_use]
    pub fn outline_px(&self, ppp: f32) -> f32 {
        if self.outline > 0.0 {
            self.outline * ppp
        } else {
            OUTLINE_PX
        }
    }
}

/// The pattern number the shader uses.
#[must_use]
pub fn pattern_number(p: sc_render::FillPattern) -> u32 {
    sc_render::FillPattern::ALL
        .iter()
        .position(|x| *x == p)
        .map_or(0, |i| i as u32)
}

/// The colour of an egui colour as straight RGBA floats.
#[must_use]
pub fn rgba(c: egui::Color32) -> [f32; 4] {
    c.to_srgba_unmultiplied().map(|v| f32::from(v) / 255.0)
}

/// How far a raster quad reaches past its tile on every side, in pixels (the uniform `ext_px`).
pub const RASTER_EXT_PX: f32 = 2.0;

/// The width of the outline of a rectangle in physical pixels (`d < 1.0` in the shader).
pub const OUTLINE_PX: f32 = 1.0;

/// The mean alpha of a vector rectangle of `w_px` by `h_px` pixels: the fill, and the outline
/// (`OUTLINE_PX` wide, inside the rectangle) over it. The outline covers the share of the
/// rectangle that lies within `OUTLINE_PX` of its border, `1 - (1 - 2o/W)(1 - 2o/H)`.
#[must_use]
pub fn effective_alpha(fill_alpha: f32, outline_alpha: f32, w_px: f32, h_px: f32) -> f32 {
    let inner = |s: f32| (1.0 - 2.0 * OUTLINE_PX / s.max(f32::EPSILON)).clamp(0.0, 1.0);
    let outline = 1.0 - inner(w_px) * inner(h_px);
    let (f, s) = (fill_alpha.clamp(0.0, 1.0), outline_alpha.clamp(0.0, 1.0));
    // Source over: an outline pixel has alpha s + f (1 - s), the inside f.
    f + outline * s * (1.0 - f)
}

/// The gain of the coverage of a raster of `style` whose rectangles are typically `size` DBU at
/// `scale` physical pixels per DBU, and whether it draws the edges of its clusters.
///
/// A style with a translucent fill and an outline (the cell boxes) is drawn as vectors with a
/// dark inside and an outline; its raster must have the same mean colour where the rectangles
/// touch, so its coverage is multiplied by the mean alpha of such a rectangle
/// ([`effective_alpha`]) over the alpha of the outline, times the boost that small features keep
/// (full below one pixel, none from four). A solid style keeps its boost. Edges are drawn when
/// the outline would be visible: a rectangle of at least two pixels in each direction.
#[must_use]
pub fn raster_gain(style: &LayerStyle, size: Option<[u32; 2]>, scale: f32) -> (f32, bool) {
    let Some(size) = size else {
        return (style.boost, false);
    };
    let translucent = style.fill[3] < style.stroke[3] && !style.cut;
    if !translucent {
        return (style.boost, false);
    }
    let (w, h) = (size[0] as f32 * scale, size[1] as f32 * scale);
    let small = w.min(h);
    let boost = 1.0 + (style.boost - 1.0) * (1.0 - (small - 1.0) / 3.0).clamp(0.0, 1.0);
    let alpha = effective_alpha(style.fill[3], style.stroke[3], w, h);
    // The shader multiplies by the alpha of the outline once more.
    (
        (alpha * boost / style.stroke[3].max(f32::EPSILON)).max(0.0),
        small >= 2.0,
    )
}

fn layer(g: &sc_render::GeometryStyle, boost: f32) -> LayerStyle {
    LayerStyle {
        stroke: rgba(g.stroke.color),
        fill: rgba(g.fill),
        pattern_color: rgba(g.pattern_color),
        pattern: pattern_number(g.pattern),
        cut: g.cut,
        tier: u32::from(g.tier),
        boost,
        outline: if g.stroke.width > OUTLINE_PX {
            g.stroke.width
        } else {
            0.0
        },
    }
}

/// The canvas in physical pixels, rounded the way egui rounds the viewport of a paint callback:
/// each edge on its own, so the size is `round(ppp * max) - round(ppp * min)`, not
/// `round(ppp * size)`. Returns the origin and the size. The shader maps the canvas to exactly
/// this viewport, so the camera, the scissors and the uniform all use these numbers.
#[must_use]
pub fn viewport_px(rect: egui::Rect, ppp: f32) -> ([f32; 2], [f32; 2]) {
    let edge = |v: f32| (ppp * v).round();
    let (l, t) = (edge(rect.min.x), edge(rect.min.y));
    let (r, b) = (edge(rect.max.x).max(l), edge(rect.max.y).max(t));
    ([l, t], [r - l, b - t])
}

/// A rectangle filled with the colour of its outline.
fn solid(g: &sc_render::GeometryStyle, boost: f32) -> LayerStyle {
    LayerStyle {
        fill: rgba(g.stroke.color),
        pattern: 0,
        cut: false,
        ..layer(g, boost)
    }
}

/// The look of `kind` on a technology layer whose style in the scheme is `g`: wires take the
/// whole style (translucent fill, the pattern of the routing direction, crisp outline), vias a
/// cut layer's outline and cross or a metal's outline and fill, obstructions the cross pattern,
/// pins a solid fill.
#[must_use]
pub fn tech_style(kind: Kind, g: &sc_render::GeometryStyle, hatch: f32) -> LayerStyle {
    match kind {
        Kind::Pins => solid(g, 4.0),
        // An outline and a sparse hatch, no fill: it must not hide what is on or under it.
        Kind::Obstructions => layer(&crate::view_style::obstruction_style(g, hatch), 1.5),
        Kind::Vias if g.cut => layer(g, 4.0),
        // The enclosure of a via is a patch of the metal it lies on, with its colour and pattern.
        Kind::ViaBelow | Kind::ViaAbove => layer(g, 4.0),
        Kind::Vias => LayerStyle {
            pattern: 0,
            ..layer(g, 4.0)
        },
        _ => layer(g, 2.0),
    }
}

/// The styles of the placement layers in [`ORDER`] from the object roles of the scheme: rows,
/// blockages (a backward diagonal pattern), instances, and the solid pins and I/O pins. The
/// slots of the technology kinds are not used for the placement group.
#[must_use]
pub fn placement_styles(style: &sc_render::RenderStyle) -> [LayerStyle; SLOTS] {
    use sc_render::FillPattern;
    let tint = |g: sc_render::GeometryStyle, alpha: f32| sc_render::GeometryStyle {
        fill: g.stroke.color.gamma_multiply(alpha),
        ..g
    };
    let role = |k: sc_tiles::Kind| crate::view_style::placement_role(k);
    let rows = layer(&style.object(role(sc_tiles::Kind::Rows)), 3.0);
    let blockage = {
        let g = style.object(role(sc_tiles::Kind::Blockages));
        sc_render::GeometryStyle {
            pattern: FillPattern::ReverseDiagonal,
            pattern_color: g.stroke.color,
            ..tint(g, 0.2)
        }
    };
    let instances = layer(
        &tint(style.object(role(sc_tiles::Kind::Instances)), 0.18),
        1.0,
    );
    // A macro is opaque: its fill is the canvas colour at full alpha, so nothing below shows.
    let macros = layer(&style.object(role(sc_tiles::Kind::Macros)), 1.0);
    // An I/O cell is drawn as a macro, in the colour of its own role.
    let io_cells = layer(&style.object(role(sc_tiles::Kind::IoCells)), 1.0);
    let pins = solid(&style.object(role(sc_tiles::Kind::Pins)), 4.0);
    let io = solid(&style.object(role(sc_tiles::Kind::IoPins)), 4.0);
    let unused = layer(&style.unknown, 1.0);
    [
        rows,
        layer(&blockage, 1.5),
        macros,
        instances,
        pins,
        io,
        unused,
        unused,
        unused,
        unused,
        unused,
        unused,
        unused,
        unused,
        unused,
        io_cells,
    ]
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniform {
    offset: [f32; 2],
    view: [f32; 2],
    scale: f32,
    tile_size: f32,
    phase: [f32; 2],
    stroke: [f32; 4],
    fill: [f32; 4],
    pcolor: [f32; 4],
    boost: f32,
    pattern: u32,
    flags: u32,
    tier: u32,
    offset_lo: [f32; 2],
    /// How far a raster quad reaches past its tile, in pixels.
    ext_px: f32,
    /// The width of the outline of a rectangle in physical pixels.
    outline_px: f32,
    /// Clock tree layer: the runs of node numbers of the selected subtree, two to an entry.
    runs: [[u32; 4]; 16],
}

/// The bit of the first meta word that marks a sink; the rest of it is the node.
pub const SINK_BIT: u32 = 1 << 31;
/// The bits of the first meta word that are the node.
pub const NODE_MASK: u32 = !SINK_BIT;

/// How many trees one row of the texture of hidden trees holds.
pub const HIDDEN_ROW: u32 = 4096;

/// One instance of the clock tree layer: a rectangle of no thickness (an elbow is two) or a sink,
/// the four arrivals of its node (early rise, early fall, late rise, late fall in ps, or a value
/// below -1e29 for none) and its node and tree.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CtInst {
    /// `[x, y, w, h]` relative to the tile origin.
    pub rect: [f32; 4],
    /// The arrivals.
    pub arr: [f32; 4],
    /// The node, and the tree with bit 16 set for a sink.
    pub meta: [u32; 2],
}

/// The instances of a clock tree tile: two for an edge (along the row of the parent, then along
/// the column of the node, as the diagram draws an elbow) and one for a sink.
#[must_use]
pub fn ct_instances(t: &sc_tiles::ctree::CtreeTile, origin: [i64; 2]) -> Vec<CtInst> {
    let none = -1.0e30_f32;
    let arr = |a: [f32; 4]| a.map(|v| if v.is_finite() { v } else { none });
    let rel = |x: i32, y: i32| {
        [
            (i64::from(x) - origin[0]) as f32,
            (i64::from(y) - origin[1]) as f32,
        ]
    };
    let mut out = Vec::with_capacity(2 * t.segments.len() + t.points.len());
    for s in &t.segments {
        let meta = [s.node & NODE_MASK, s.tree];
        let (a, b) = (rel(s.at[0], s.at[1]), rel(s.at[2], s.at[3]));
        out.push(CtInst {
            rect: [a[0].min(b[0]), a[1], (a[0] - b[0]).abs(), 0.0],
            arr: arr(s.arrival),
            meta,
        });
        out.push(CtInst {
            rect: [b[0], a[1].min(b[1]), 0.0, (a[1] - b[1]).abs()],
            arr: arr(s.arrival),
            meta,
        });
    }
    for p in &t.points {
        let at = rel(p.at[0], p.at[1]);
        out.push(CtInst {
            rect: [at[0], at[1], 0.0, 0.0],
            arr: arr(p.arrival),
            meta: [(p.node & NODE_MASK) | SINK_BIT, p.tree],
        });
    }
    out
}

/// The bit of the first meta word of a rule check instance that marks a bin; the low byte is the
/// rule kind of a marker.
pub const BIN_BIT: u32 = 1 << 31;

/// One instance of the rule check layer: a marker (its rectangle, drawn at least `min_px` across
/// with an outline, a faint fill and a cross in the hue of its rule) or a bin of the density
/// raster (its rectangle filled in the alert hue, stronger with its count).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct DrcInst {
    /// `[x, y, w, h]` relative to the tile origin.
    pub rect: [f32; 4],
    /// The rule kind of a marker, or [`BIN_BIT`] for a bin; and the count of a bin.
    pub meta: [u32; 2],
}

/// The instances of a rule check tile: one per marker and one per bin with markers, its cell cut
/// to the die `die` (DBU) when one is given. The grid of the bins and their counts stay; only
/// the drawn rectangle is cut.
#[must_use]
pub fn drc_instances(
    t: &sc_tiles::drc::DrcTile,
    origin: [i64; 2],
    die: Option<[i64; 4]>,
) -> Vec<DrcInst> {
    let mut out = Vec::with_capacity(t.markers.len() + t.bins.len());
    for m in &t.markers {
        out.push(DrcInst {
            rect: instance_rect(m.rect, origin),
            meta: [u32::from(m.rule), 0],
        });
    }
    let bin = i64::from(t.bin);
    for b in t.bins.iter().filter(|b| b.total() > 0) {
        let x = i64::from(b.at[0]) * bin;
        let y = i64::from(b.at[1]) * bin;
        if let Some(i) = bin_instance([x, y, x + bin, y + bin], origin, die, b.total()) {
            out.push(i);
        }
    }
    out
}

/// The instance of one cell of a heat map: its rectangle `r` cut to the die `die` when one is
/// given, drawn as strong as `value` over the largest value of the frame. The one function of
/// the bins of the rule check and of the cells of the route map; nothing when the cell is
/// outside the die.
#[must_use]
pub fn bin_instance(
    r: [i64; 4],
    origin: [i64; 2],
    die: Option<[i64; 4]>,
    value: u64,
) -> Option<DrcInst> {
    let cell = cut_to_die(r, die)?;
    let r = cell.map(|v| i32::try_from(v).unwrap_or(i32::MAX));
    Some(DrcInst {
        rect: instance_rect(r, origin),
        meta: [BIN_BIT, u32::try_from(value).unwrap_or(u32::MAX)],
    })
}

/// The instances of a route map tile in `view`: one per cell with a value above 0.
#[must_use]
pub fn heat_instances(
    t: &sc_tiles::heat::HeatTile,
    view: crate::kit::overlay::heat::HeatView,
    origin: [i64; 2],
    die: Option<[i64; 4]>,
) -> Vec<DrcInst> {
    // A route without capacity has demand only.
    let mode = if t.has_cap {
        view.mode
    } else {
        sc_tiles::heat::HeatMode::Demand
    };
    let mut out = Vec::with_capacity(t.cells.len());
    for k in 0..t.cells.len() {
        let v = t.value(k, mode, view.mask);
        let Some(r) = t.rect(k) else { continue };
        if v == 0 {
            continue;
        }
        if let Some(i) = bin_instance(r.map(i64::from), origin, die, v) {
            out.push(i);
        }
    }
    out
}

/// The box `r` cut to the die `die`, or none when nothing of it is on the die; `r` as it is
/// without a die.
#[must_use]
pub fn cut_to_die(r: [i64; 4], die: Option<[i64; 4]>) -> Option<[i64; 4]> {
    let Some(d) = die else { return Some(r) };
    let c = [
        r[0].max(d[0]),
        r[1].max(d[1]),
        r[2].min(d[2]),
        r[3].min(d[3]),
    ];
    (c[0] < c[2] && c[1] < c[3]).then_some(c)
}

/// What the rule check layer is drawn with in a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct DrcDraw {
    /// The hue of each rule kind (`sc_drc::Rule::ALL` order), straight RGBA.
    pub colors: Vec<[f32; 4]>,
    /// The rule kinds whose markers are off, a bit each.
    pub hidden: u32,
    /// The hue of the bins, straight RGBA.
    pub alert: [f32; 4],
    /// The count of a bin at full strength: the largest bin of the loaded tiles of the level.
    pub max_bin: f32,
    /// The least size of a marker on screen, in physical pixels.
    pub min_px: f32,
    /// The width of the outline and the cross of a marker, in physical pixels.
    pub line_px: f32,
    /// The canvas colour at the strength the layout is dimmed with (straight RGBA): a quad of it
    /// is drawn over the layout and under the first piece of the layer, as the clock tree layer
    /// does. A zero alpha draws none.
    pub layout_dim: [f32; 4],
    /// The second hue of a diverging scale (the warm one above the midpoint), straight RGBA.
    pub warm: [f32; 4],
    /// How a bin is coloured from its value.
    pub scale: BinScale,
}

/// How the value of a bin gives its colour (`vs_drc` has the same three cases).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinScale {
    /// One hue, `0.08 + 0.85 * value / max`, with a half-pixel gap between bins: the rule check.
    Alert,
    /// One hue from transparent at 0 to strong at the largest value, cells abutting.
    Sequential,
    /// The cool hue fading to transparent at 0 up to the midpoint (this value), the warm hue
    /// from the midpoint, strong at twice the midpoint; cells abutting.
    Diverging(u32),
}

impl BinScale {
    /// The `flags` and the midpoint of the uniform.
    fn bits(self) -> (u32, f32) {
        match self {
            BinScale::Alert => (0, 0.0),
            BinScale::Sequential => (FLAG_SEQUENTIAL, 0.0),
            #[allow(clippy::cast_precision_loss, reason = "a midpoint far below 2^24")]
            BinScale::Diverging(mid) => (FLAG_DIVERGING, mid.max(1) as f32),
        }
    }
}

/// `flags` bit of a sequential bin scale (as in the shader).
const FLAG_SEQUENTIAL: u32 = 4;
/// `flags` bit of a diverging bin scale (as in the shader).
const FLAG_DIVERGING: u32 = 8;

impl DrcDraw {
    /// The uniform of a draw: the hues packed as RGBA8 in the runs, four to an entry.
    fn uniform(&self, base: &Uniform) -> Uniform {
        let mut runs = [[0u32; 4]; 16];
        for (i, c) in self.colors.iter().take(64).enumerate() {
            let b = c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u32);
            runs[i / 4][i % 4] = b[0] | (b[1] << 8) | (b[2] << 16) | (b[3] << 24);
        }
        let (flags, mid) = self.scale.bits();
        Uniform {
            stroke: self.alert,
            pcolor: self.warm,
            flags,
            phase: [mid, 0.0],
            boost: self.max_bin.max(1.0),
            tier: self.hidden,
            ext_px: self.min_px,
            outline_px: self.line_px,
            runs,
            ..*base
        }
    }
}

/// The flag of the first meta word of a hierarchy instance that marks a macro.
pub const HIER_MACRO: u32 = 1 << 8;

/// One instance of the hierarchy layer: a cell or macro (its rectangle, drawn at least `min_px`
/// across, filled in the colour of its class with an outline) or a bin of the raster (its
/// rectangle in the colour of the class that owns it, as strong as its cover).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct HierInst {
    /// `[x, y, w, h]` relative to the tile origin.
    pub rect: [f32; 4],
    /// The class (low byte), [`HIER_MACRO`] for a macro, [`BIN_BIT`] for a bin; and the cover of
    /// a bin, 1 to 255.
    pub meta: [u32; 2],
}

/// The instances of a hierarchy tile: one per cell or macro and one per bin, a bin cut to the die
/// `die` (DBU) when one is given.
#[must_use]
pub fn hier_instances(
    t: &sc_tiles::hier::HierTile,
    origin: [i64; 2],
    die: Option<[i64; 4]>,
) -> Vec<HierInst> {
    let mut out = Vec::with_capacity(t.cells.len() + t.bins.len());
    for c in &t.cells {
        let macro_bit = if c.class & sc_tiles::hier::MACRO != 0 {
            HIER_MACRO
        } else {
            0
        };
        out.push(HierInst {
            rect: instance_rect(c.rect, origin),
            meta: [u32::from(c.class & !sc_tiles::hier::MACRO) | macro_bit, 0],
        });
    }
    let bin = i64::from(t.bin);
    for b in &t.bins {
        // The column and the row of a bin count from the corner of its tile; the die is in the
        // coordinates of the design.
        let x = origin[0] + i64::from(b.at[0]) * bin;
        let y = origin[1] + i64::from(b.at[1]) * bin;
        let Some(cell) = cut_to_die([x, y, x + bin, y + bin], die) else {
            continue;
        };
        let r = cell.map(|v| i32::try_from(v).unwrap_or(i32::MAX));
        out.push(HierInst {
            rect: instance_rect(r, origin),
            meta: [BIN_BIT | u32::from(b.class), u32::from(b.cover)],
        });
    }
    out
}

/// What the hierarchy layer is drawn with in a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct HierDraw {
    /// The colour of each hue (index 0 the colour of a selected cell without a hue, the colour
    /// the placement draws cells in; 1 to 12 the hues; 13 the selection colour), straight RGBA.
    pub colors: Vec<[f32; 4]>,
    /// The strength of a cell outside the selection, 0 to 1.
    pub dim: f32,
    /// The alpha of the fill of a cell.
    pub fill_alpha: f32,
    /// The alpha of a bin at full cover.
    pub raster_alpha: f32,
    /// The least size of a cell on screen, in physical pixels.
    pub min_px: f32,
    /// The width of the outline of a cell, in physical pixels.
    pub line_px: f32,
    /// The canvas colour at the strength the layout is dimmed with (straight RGBA): a quad of it
    /// is drawn over the layout and under the layer. A zero alpha draws none.
    pub layout_dim: [f32; 4],
}

impl HierDraw {
    /// The uniform of a draw: the colours packed as RGBA8 in the runs, four to an entry.
    fn uniform(&self, base: &Uniform) -> Uniform {
        let mut runs = [[0u32; 4]; 16];
        for (i, c) in self.colors.iter().take(64).enumerate() {
            let b = c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u32);
            runs[i / 4][i % 4] = b[0] | (b[1] << 8) | (b[2] << 16) | (b[3] << 24);
        }
        Uniform {
            fill: [self.fill_alpha, self.raster_alpha, self.dim, 0.0],
            ext_px: self.min_px,
            outline_px: self.line_px,
            runs,
            ..*base
        }
    }
}

/// What the clock tree layer is drawn with in a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct CtreeDraw {
    /// The three stops of the arrival scale, straight RGBA.
    pub stops: [[f32; 4]; 3],
    /// The arrival at the end of the scale, ps.
    pub max_ps: f32,
    /// Which arrival: 0 early rise, 1 early fall, 2 late rise, 3 late fall.
    pub kind: u32,
    /// The opacity of what is outside the selected subtree.
    pub dim: f32,
    /// The tree and the runs `[start, end)` of node numbers of the selected subtree, if any. More
    /// than 32 runs are merged at the end into one that covers the rest.
    pub selection: Option<(u32, Vec<[u32; 2]>)>,
    /// The trees whose layer is off, ascending: any number of them (a texture holds a byte for
    /// each tree up to the largest, so there is no mask and no limit of 32).
    pub hidden: Vec<u32>,
    /// The sinks are drawn.
    pub sinks: bool,
    /// The width of an edge in physical pixels.
    pub line_px: f32,
    /// The canvas colour at the strength the layout is dimmed with (straight RGBA): a quad of it
    /// is drawn over the layout and under the layer, in the same pass, so the layer is never
    /// under it. A zero alpha draws none.
    pub layout_dim: [f32; 4],
}

impl CtreeDraw {
    /// The uniform of a draw.
    fn uniform(&self, base: &Uniform) -> Uniform {
        let mut runs = [[0u32; 4]; 16];
        if let Some((_, r)) = &self.selection {
            let mut flat: Vec<[u32; 2]> = r.iter().take(32).copied().collect();
            if r.len() > 32 {
                // The rest is covered by one run from the first node of the 32nd to the end.
                let last = r.last().map_or(0, |x| x[1]);
                if let Some(x) = flat.last_mut() {
                    x[1] = last;
                }
            }
            for (i, x) in flat.iter().enumerate() {
                runs[i / 2][(i % 2) * 2] = x[0];
                runs[i / 2][(i % 2) * 2 + 1] = x[1];
            }
        }
        let tree = self.selection.as_ref().map_or(0, |s| s.0);
        Uniform {
            stroke: self.stops[0],
            fill: self.stops[1],
            pcolor: self.stops[2],
            boost: self.max_ps.max(1.0),
            pattern: self.kind.min(3),
            flags: u32::from(self.sinks) | (u32::from(self.selection.is_some()) << 1),
            // The tree of the selection, whole: the field is not used by this layer otherwise.
            tier: tree,
            outline_px: self.dim,
            ext_px: self.line_px,
            runs,
            ..*base
        }
    }
}

struct GpuLayer {
    slot: usize,
    /// The buffer and the number of rectangles.
    instances: Option<(wgpu::Buffer, u32)>,
    raster: Option<wgpu::BindGroup>,
}

struct GpuTile {
    layers: Vec<GpuLayer>,
    /// The instances of the clock tree layer and their number.
    ct: Option<(wgpu::Buffer, u32)>,
    /// The instances of the rule check layer and their number.
    drc: Option<(wgpu::Buffer, u32)>,
    /// The instances of the hierarchy layer and their number.
    hier: Option<(wgpu::Buffer, u32)>,
    /// The bytes of its buffers and textures.
    bytes: u64,
}

/// The bytes of the instance buffer `b`, if any.
fn buf_bytes(b: Option<&(wgpu::Buffer, u32)>) -> u64 {
    b.map_or(0, |(b, _)| b.size())
}

#[derive(Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "what a prepared draw is: the dim quad, a layer built on request, or a layout layer"
)]
struct Prepared {
    /// The dimming quad of the layout under the clock tree layer.
    dim: bool,
    ct: bool,
    drc: bool,
    hier: bool,
    group: u16,
    source: TileId,
    layer: usize,
    raster: bool,
    uoffset: u32,
    clip: [i32; 4],
}

/// Everything the callbacks share, stored in the egui-wgpu callback resources.
pub struct GpuState {
    vector: wgpu::RenderPipeline,
    ctree: wgpu::RenderPipeline,
    drc: wgpu::RenderPipeline,
    hier: wgpu::RenderPipeline,
    raster: wgpu::RenderPipeline,
    /// One rectangle far larger than any view, in coordinates from the camera centre.
    dim: wgpu::Buffer,
    /// The trees that are off, a byte each in a texture, and what it holds now.
    hidden_layout: wgpu::BindGroupLayout,
    hidden: HiddenTrees,
    ubuf: wgpu::Buffer,
    ubuf_size: u64,
    ubind: wgpu::BindGroup,
    ulayout: wgpu::BindGroupLayout,
    tex_layout: wgpu::BindGroupLayout,
    align: u64,
    res: Residency<GpuTile>,
    frame: Vec<Prepared>,
    /// Tiles resident on the GPU.
    pub resident: usize,
    /// The bytes of the buffers and textures of the resident tiles.
    pub gpu_bytes: u64,
}

/// The texture of the trees that are off: a byte for each tree, `HIDDEN_ROW` to a row, and the
/// trees it was made from (to see when it is out of date).
struct HiddenTrees {
    ids: Vec<u32>,
    bind: wgpu::BindGroup,
}

/// The size of the texture of hidden trees for the largest hidden tree: whole rows, one at least.
#[must_use]
pub fn hidden_extent(ids: &[u32]) -> [u32; 2] {
    let rows = ids.last().map_or(1, |&m| m / HIDDEN_ROW + 1);
    [HIDDEN_ROW, rows]
}

fn hidden_trees(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    ids: &[u32],
) -> HiddenTrees {
    let [w, h] = hidden_extent(ids);
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hidden trees"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Uint,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut bytes = vec![0u8; (w * h) as usize];
    for &t in ids {
        bytes[t as usize] = 1;
    }
    queue.write_texture(
        tex.as_image_copy(),
        &bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("hidden trees"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::TextureView(&view),
        }],
    });
    HiddenTrees {
        ids: ids.to_vec(),
        bind,
    }
}

const UNIFORM: u64 = std::mem::size_of::<Uniform>() as u64;

/// The uniform slots a buffer holds before it grows.
const UNIFORM_SLOTS: u64 = 256;

/// The distance between two uniforms in the buffer: the size of one rounded up to a multiple of
/// the device's `min_uniform_buffer_offset_alignment`. A dynamic offset must be such a multiple
/// (a device refuses any other, and the shader validation does not see it), so the stride is the
/// size only when the size is already a multiple; the alignment is read from the device and never
/// assumed.
#[must_use]
pub fn uniform_stride(size: u64, align: u64) -> u64 {
    size.div_ceil(align.max(1)) * align.max(1)
}

fn make_ubuf(
    device: &wgpu::Device,
    ulayout: &wgpu::BindGroupLayout,
    size: u64,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("tile uniforms"),
        size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("tile uniform bind"),
        layout: ulayout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buf,
                offset: 0,
                size: wgpu::BufferSize::new(UNIFORM),
            }),
        }],
    });
    (buf, bind)
}

impl GpuState {
    /// Creates the pipelines for a target format.
    #[must_use]
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: wgpu::TextureFormat,
    ) -> GpuState {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tiles"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let ulayout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tile uniform layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(UNIFORM),
                },
                count: None,
            }],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tile raster layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    sample_type: wgpu::TextureSampleType::Uint,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            }],
        });
        let vector_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tile vector layout"),
            bind_group_layouts: &[Some(&ulayout)],
            immediate_size: 0,
        });
        let raster_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tile raster layout"),
            bind_group_layouts: &[Some(&ulayout), Some(&tex_layout)],
            immediate_size: 0,
        });
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let pipeline = |label,
                        layout: &wgpu::PipelineLayout,
                        vs: &str,
                        fs: &str,
                        buffers: &[Option<wgpu::VertexBufferLayout<'_>>]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
                    buffers,
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let vector = pipeline(
            "tile rects",
            &vector_layout,
            "vs_rect",
            "fs_rect",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: 16,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4],
            })],
        );
        let hidden_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hidden trees layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    sample_type: wgpu::TextureSampleType::Uint,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            }],
        });
        let ctree_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("clock tree layout"),
            bind_group_layouts: &[Some(&ulayout), Some(&hidden_layout)],
            immediate_size: 0,
        });
        let ctree = pipeline(
            "clock tree",
            &ctree_layout,
            "vs_ct",
            "fs_ct",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<CtInst>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Uint32x2],
            })],
        );
        let drc = pipeline(
            "rule check",
            &vector_layout,
            "vs_drc",
            "fs_drc",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<DrcInst>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Uint32x2],
            })],
        );
        let hier = pipeline(
            "hierarchy",
            &vector_layout,
            "vs_hier",
            "fs_hier",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<HierInst>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Uint32x2],
            })],
        );
        let raster = pipeline("tile rasters", &raster_layout, "vs_tile", "fs_raster", &[]);
        let align = uniform_stride(
            UNIFORM,
            u64::from(device.limits().min_uniform_buffer_offset_alignment),
        );
        let ubuf_size = align * UNIFORM_SLOTS;
        let (ubuf, ubind) = make_ubuf(device, &ulayout, ubuf_size);
        GpuState {
            vector,
            ctree,
            drc,
            hier,
            raster,
            hidden: hidden_trees(device, queue, &hidden_layout, &[]),
            hidden_layout,
            dim: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("layout dim"),
                contents: bytemuck::cast_slice(&[[-1.0e8_f32, -1.0e8, 2.0e8, 2.0e8]]),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            ubuf,
            ubuf_size,
            ubind,
            ulayout,
            tex_layout,
            align,
            res: Residency::default(),
            frame: Vec::new(),
            resident: 0,
            gpu_bytes: 0,
        }
    }

    fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_layout: &wgpu::BindGroupLayout,
        world: &World,
        die: Option<[i64; 4]>,
        up: &Upload,
    ) -> GpuTile {
        let l = &*up.loaded;
        let b = l.id.bounds(world);
        let origin = [b[0], b[1]];
        if let Some(ct) = &l.ctree {
            let data = ct_instances(ct, origin);
            let buf = (!data.is_empty()).then(|| {
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("clock tree instances"),
                    contents: bytemuck::cast_slice(&data),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (buf, data.len() as u32)
            });
            let bytes = buf_bytes(buf.as_ref());
            return GpuTile {
                layers: Vec::new(),
                ct: buf,
                drc: None,
                hier: None,
                bytes,
            };
        }
        if let Some(t) = &l.drc {
            let data = drc_instances(t, origin, die);
            let buf = (!data.is_empty()).then(|| {
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("rule check instances"),
                    contents: bytemuck::cast_slice(&data),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (buf, data.len() as u32)
            });
            let bytes = buf_bytes(buf.as_ref());
            return GpuTile {
                layers: Vec::new(),
                ct: None,
                drc: buf,
                hier: None,
                bytes,
            };
        }
        if let Some(t) = &l.route {
            let data = heat_instances(t, up.heat, origin, die);
            let buf = (!data.is_empty()).then(|| {
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("route map instances"),
                    contents: bytemuck::cast_slice(&data),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (buf, data.len() as u32)
            });
            let bytes = buf_bytes(buf.as_ref());
            return GpuTile {
                layers: Vec::new(),
                ct: None,
                drc: buf,
                hier: None,
                bytes,
            };
        }
        if let Some(t) = &l.hier {
            let data = hier_instances(t, origin, die);
            let buf = (!data.is_empty()).then(|| {
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("hierarchy instances"),
                    contents: bytemuck::cast_slice(&data),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (buf, data.len() as u32)
            });
            let bytes = buf_bytes(buf.as_ref());
            return GpuTile {
                layers: Vec::new(),
                ct: None,
                drc: None,
                hier: buf,
                bytes,
            };
        }
        // The only decoded copy: it goes once its textures are written.
        let rasters = up.take_rasters();
        let mut layers = Vec::new();
        let mut bytes = 0u64;
        for slot in PAINT {
            let kind = &ORDER[slot];
            let (feats, raster) = of_kind(&l.tile, &rasters, *kind);
            let feats = Some(&feats);
            let raster = raster.as_ref();
            if feats.is_none_or(Vec::is_empty) && raster.is_none() {
                continue;
            }
            let instances = feats.filter(|f| !f.is_empty()).map(|f| {
                let data: Vec<[f32; 4]> = f.iter().map(|x| instance_rect(x.rect, origin)).collect();
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("tile instances"),
                    contents: bytemuck::cast_slice(&data),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (buf, data.len() as u32)
            });
            bytes += buf_bytes(instances.as_ref());
            let raster = raster.map(|r| {
                // Two samples a texel: the high nibble is the even sample of the row.
                let size = wgpu::Extent3d {
                    width: (RASTER / 2) as u32,
                    height: RASTER as u32,
                    depth_or_array_layers: 1,
                };
                let tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("tile raster"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Uint,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    r.packed(),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some((RASTER / 2) as u32),
                        rows_per_image: Some(RASTER as u32),
                    },
                    size,
                );
                bytes += texture_bytes(&tex);
                let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("tile raster bind"),
                    layout: tex_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    }],
                })
            });
            layers.push(GpuLayer {
                slot,
                instances,
                raster,
            });
        }
        GpuTile {
            layers,
            ct: None,
            drc: None,
            hier: None,
            bytes,
        }
    }
}

/// The bytes of the one level of `tex`.
fn texture_bytes(tex: &wgpu::Texture) -> u64 {
    let block = u64::from(tex.format().block_copy_size(None).unwrap_or(0));
    u64::from(tex.width()) * u64::from(tex.height()) * block
}

/// One frame of drawing for one canvas.
pub struct TileCallback {
    /// The world (for tile origins).
    pub world: World,
    /// The die in DBU: the bins of the rule check are cut to it.
    pub die: Option<[i64; 4]>,
    /// What the GPU does first, and the content id the draws belong to.
    pub work: GpuWork,
    /// What to draw.
    pub draws: Vec<Draw>,
    /// Physical pixels per DBU.
    pub scale: f32,
    /// Physical pixels per point (the outline of a macro is 1.5 points).
    pub ppp: f32,
    /// The alpha of the hatch of an obstruction (`RenderStyle::obstruction_alpha`).
    pub hatch: f32,
    /// Canvas size in physical pixels.
    pub view: [f32; 2],
    /// What is switched on.
    pub vis: super::Visibility,
    /// The styles of the placement layers, by `ORDER` slot.
    pub placement: [LayerStyle; SLOTS],
    /// The style of each technology layer in the active scheme, ascending by layer index; a layer
    /// that is not listed takes `unknown`.
    pub tech: Vec<(u32, sc_render::GeometryStyle)>,
    /// The style of a layer the scheme does not know.
    pub unknown: sc_render::GeometryStyle,
    /// Per technology layer: it is a routing layer (the metals the enclosures of a via lie on).
    pub routing: Vec<bool>,
    /// The typical size in DBU of the rectangles of each layer, as the entries (technology layer
    /// or `Layer::NONE`, kind, size), from the metadata.
    pub sizes: Vec<(u16, Kind, [u32; 2])>,
    /// The clock tree layer of this frame, if it is on.
    pub ctree: Option<CtreeDraw>,
    /// The rule check layer of this frame, if it is on.
    pub drc: Option<DrcDraw>,
    /// The route map layer of this frame, if it is on: the bins path of the rule check with its
    /// own hue and largest value.
    pub route: Option<DrcDraw>,
    /// The hierarchy layer of this frame, if it is on.
    pub hier: Option<HierDraw>,
    /// The camera centre in DBU (f64, for the pattern phase).
    pub center: [f64; 2],
    /// The top left of the canvas in physical pixels of the window, as the viewport has it.
    pub origin_px: [f32; 2],
}

/// The phase of the pattern for a camera: the fragment at window pixel `f` is at the world pixel
/// `(f.x + phase.x, f.y + phase.y)` modulo [`sc_render::PHASE_PERIOD`] (x right, y down, with
/// the world y flipped), so a pattern is fixed to the layout under pan and zoom and the same for
/// every rectangle and tile. The product of the centre and the scale is formed in f64 and
/// reduced before it becomes an f32.
#[must_use]
pub fn pattern_phase(
    center: [f64; 2],
    scale: f32,
    view: [f32; 2],
    origin_px: [f32; 2],
) -> [f32; 2] {
    let period = sc_render::PHASE_PERIOD;
    let s = f64::from(scale);
    [
        (center[0] * s - f64::from(origin_px[0]) - f64::from(view[0]) / 2.0).rem_euclid(period)
            as f32,
        (-center[1] * s - f64::from(origin_px[1]) - f64::from(view[1]) / 2.0).rem_euclid(period)
            as f32,
    ]
}

impl TileCallback {
    fn phase(&self) -> [f32; 2] {
        pattern_phase(self.center, self.scale, self.view, self.origin_px)
    }

    /// The style of the layer in `slot` of the blob `group`.
    fn style_of(&self, group: u16, slot: usize) -> LayerStyle {
        if group == sc_tiles::PLACEMENT {
            return self.placement[slot];
        }
        group_style(
            &self.tech,
            &self.unknown,
            &self.routing,
            group,
            ORDER[slot],
            self.hatch,
        )
    }
}

/// The routing layer an enclosure lies on: the nearest routing layer below the cut layer `cut`
/// for `ViaBelow`, above it for `ViaAbove`. `routing` is the routing flag per technology layer.
#[must_use]
pub fn enclosure_metal(routing: &[bool], cut: u16, kind: Kind) -> Option<u16> {
    let cut = usize::from(cut);
    let found = match kind {
        Kind::ViaBelow => (0..cut.min(routing.len())).rev().find(|i| routing[*i]),
        Kind::ViaAbove => (cut + 1..routing.len()).find(|i| routing[*i]),
        _ => None,
    };
    found.and_then(|i| u16::try_from(i).ok())
}

/// The look of `kind` in the blob `group` of a technology layer: the style of the layer, or for an
/// enclosure of a via (a layer of the cut group) the style of the metal it lies on.
#[must_use]
pub fn group_style(
    tech: &[(u32, sc_render::GeometryStyle)],
    unknown: &sc_render::GeometryStyle,
    routing: &[bool],
    group: u16,
    kind: Kind,
    hatch: f32,
) -> LayerStyle {
    // Special wiring looks like the regular wiring it is the counterpart of.
    let kind = kind.regular();
    let layer = if matches!(kind, Kind::ViaBelow | Kind::ViaAbove) {
        enclosure_metal(routing, group, kind).unwrap_or(group)
    } else {
        group
    };
    let g = tech
        .binary_search_by_key(&u32::from(layer), |(id, _)| *id)
        .map_or(unknown, |i| &tech[i].1);
    tech_style(kind, g, hatch)
}

#[cfg(any(test, not(target_arch = "wasm32")))]
impl GpuState {
    /// The draws of `cb` whose tile the GPU does not hold: they are left out of the frame.
    pub(crate) fn missing(&self, cb: &TileCallback) -> usize {
        let held = |d: &super::Draw| self.res.tiles.contains_key(&(d.group, d.source));
        cb.draws.iter().filter(|d| !held(d)).count()
    }
}

impl CallbackTrait for TileCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(state) = resources.get_mut::<GpuState>() else {
            return Vec::new();
        };
        if let Some(cd) = &self.ctree
            && cd.hidden != state.hidden.ids
        {
            state.hidden = hidden_trees(device, queue, &state.hidden_layout, &cd.hidden);
        }
        let tex_layout = &state.tex_layout;
        state.res.apply_sized(
            &self.work,
            |l| GpuState::build(device, queue, tex_layout, &self.world, self.die, l),
            |t| t.bytes,
        );
        state.resident = state.res.tiles.len();
        state.gpu_bytes = state.res.bytes;
        state.frame.clear();
        let mut bytes: Vec<u8> = Vec::new();
        let align = state.align as usize;
        let mut count = 0u32;
        let mut dimmed = false;
        for d in &self.draws {
            let Some(tile) = state.res.tiles.get(&(d.group, d.source)) else {
                continue;
            };
            if d.group == super::CTREE_GROUP {
                let (Some(cd), Some((_, n))) = (&self.ctree, &tile.ct) else {
                    continue;
                };
                if !dimmed && cd.layout_dim[3] > 0.0 {
                    // Once, after the layout and before the first piece of the layer.
                    dimmed = true;
                    let base = Uniform {
                        offset: [0.0; 2],
                        view: self.view,
                        scale: self.scale,
                        tile_size: 0.0,
                        phase: [0.0; 2],
                        stroke: [0.0; 4],
                        fill: cd.layout_dim,
                        pcolor: [0.0; 4],
                        boost: 1.0,
                        pattern: 0,
                        flags: 0,
                        tier: 0,
                        offset_lo: [0.0; 2],
                        ext_px: 1.0,
                        outline_px: 0.0,
                        runs: [[0; 4]; 16],
                    };
                    let at = bytes.len();
                    bytes.extend_from_slice(bytemuck::bytes_of(&base));
                    bytes.resize(at + align, 0);
                    state.frame.push(Prepared {
                        dim: true,
                        ct: false,
                        drc: false,
                        hier: false,
                        group: d.group,
                        source: d.source,
                        layer: 0,
                        raster: false,
                        uoffset: at as u32,
                        clip: [0, 0, self.view[0] as i32, self.view[1] as i32],
                    });
                    count += 1;
                }
                if *n == 0 {
                    continue;
                }
                let base = Uniform {
                    offset: d.offset,
                    view: self.view,
                    scale: self.scale,
                    tile_size: d.tile_size,
                    phase: [0.0; 2],
                    stroke: [0.0; 4],
                    fill: [0.0; 4],
                    pcolor: [0.0; 4],
                    boost: 1.0,
                    pattern: 0,
                    flags: 0,
                    tier: 0,
                    offset_lo: d.offset_lo,
                    ext_px: 1.0,
                    outline_px: 1.0,
                    runs: [[0; 4]; 16],
                };
                let u = cd.uniform(&base);
                let at = bytes.len();
                bytes.extend_from_slice(bytemuck::bytes_of(&u));
                bytes.resize(at + align, 0);
                state.frame.push(Prepared {
                    dim: false,
                    ct: true,
                    drc: false,
                    hier: false,
                    group: d.group,
                    source: d.source,
                    layer: 0,
                    raster: false,
                    uoffset: at as u32,
                    clip: d.clip,
                });
                count += 1;
                continue;
            }
            if d.group == super::HIER_GROUP {
                let (Some(hd), Some(_)) = (&self.hier, &tile.hier) else {
                    continue;
                };
                let plain = |fill: [f32; 4]| Uniform {
                    offset: [0.0; 2],
                    view: self.view,
                    scale: self.scale,
                    tile_size: 0.0,
                    phase: [0.0; 2],
                    stroke: [0.0; 4],
                    fill,
                    pcolor: [0.0; 4],
                    boost: 1.0,
                    pattern: 0,
                    flags: 0,
                    tier: 0,
                    offset_lo: [0.0; 2],
                    ext_px: 1.0,
                    outline_px: 0.0,
                    runs: [[0; 4]; 16],
                };
                if !dimmed && hd.layout_dim[3] > 0.0 {
                    // Once, after the layout and before the first piece of the layer.
                    dimmed = true;
                    let at = bytes.len();
                    bytes.extend_from_slice(bytemuck::bytes_of(&plain(hd.layout_dim)));
                    bytes.resize(at + align, 0);
                    state.frame.push(Prepared {
                        dim: true,
                        ct: false,
                        drc: false,
                        hier: false,
                        group: d.group,
                        source: d.source,
                        layer: 0,
                        raster: false,
                        uoffset: at as u32,
                        clip: [0, 0, self.view[0] as i32, self.view[1] as i32],
                    });
                    count += 1;
                }
                let base = Uniform {
                    offset: d.offset,
                    tile_size: d.tile_size,
                    offset_lo: d.offset_lo,
                    outline_px: 1.0,
                    ..plain([0.0; 4])
                };
                let u = hd.uniform(&base);
                let at = bytes.len();
                bytes.extend_from_slice(bytemuck::bytes_of(&u));
                bytes.resize(at + align, 0);
                state.frame.push(Prepared {
                    dim: false,
                    ct: false,
                    drc: false,
                    hier: true,
                    group: d.group,
                    source: d.source,
                    layer: 0,
                    raster: false,
                    uoffset: at as u32,
                    clip: d.clip,
                });
                count += 1;
                continue;
            }
            if d.group == super::DRC_GROUP
                || d.group == super::DRC_BIN_GROUP
                || d.group == super::ROUTE_GROUP
            {
                let params = if d.group == super::ROUTE_GROUP {
                    &self.route
                } else {
                    &self.drc
                };
                let (Some(dd), Some(_)) = (params, &tile.drc) else {
                    continue;
                };
                if !dimmed && dd.layout_dim[3] > 0.0 {
                    // Once, after the layout and before the first piece of the layer.
                    dimmed = true;
                    let plain = Uniform {
                        offset: [0.0; 2],
                        view: self.view,
                        scale: self.scale,
                        tile_size: 0.0,
                        phase: [0.0; 2],
                        stroke: [0.0; 4],
                        fill: dd.layout_dim,
                        pcolor: [0.0; 4],
                        boost: 1.0,
                        pattern: 0,
                        flags: 0,
                        tier: 0,
                        offset_lo: [0.0; 2],
                        ext_px: 1.0,
                        outline_px: 0.0,
                        runs: [[0; 4]; 16],
                    };
                    let at = bytes.len();
                    bytes.extend_from_slice(bytemuck::bytes_of(&plain));
                    bytes.resize(at + align, 0);
                    state.frame.push(Prepared {
                        dim: true,
                        ct: false,
                        drc: false,
                        hier: false,
                        group: d.group,
                        source: d.source,
                        layer: 0,
                        raster: false,
                        uoffset: at as u32,
                        clip: [0, 0, self.view[0] as i32, self.view[1] as i32],
                    });
                    count += 1;
                }
                let base = Uniform {
                    offset: d.offset,
                    view: self.view,
                    scale: self.scale,
                    tile_size: d.tile_size,
                    phase: [0.0; 2],
                    stroke: [0.0; 4],
                    fill: [0.0; 4],
                    pcolor: [0.0; 4],
                    boost: 1.0,
                    pattern: 0,
                    flags: 0,
                    tier: 0,
                    offset_lo: d.offset_lo,
                    ext_px: 1.0,
                    outline_px: 1.0,
                    runs: [[0; 4]; 16],
                };
                let u = dd.uniform(&base);
                let at = bytes.len();
                bytes.extend_from_slice(bytemuck::bytes_of(&u));
                bytes.resize(at + align, 0);
                state.frame.push(Prepared {
                    dim: false,
                    ct: false,
                    drc: true,
                    hier: false,
                    group: d.group,
                    source: d.source,
                    layer: 0,
                    raster: false,
                    uoffset: at as u32,
                    clip: d.clip,
                });
                count += 1;
                continue;
            }
            for (li, gl) in tile.layers.iter().enumerate() {
                if !self.vis.shows(d.group, ORDER[gl.slot]) {
                    continue;
                }
                let st = self.style_of(d.group, gl.slot);
                for raster in [true, false] {
                    if (raster && gl.raster.is_none()) || (!raster && gl.instances.is_none()) {
                        continue;
                    }
                    let (boost, edges) = if raster {
                        let tech = if d.group == sc_tiles::PLACEMENT {
                            sc_tiles::Layer::NONE
                        } else {
                            d.group
                        };
                        let size = self
                            .sizes
                            .iter()
                            .find(|s| s.0 == tech && s.1 == ORDER[gl.slot])
                            .map(|s| s.2);
                        raster_gain(&st, size, self.scale)
                    } else {
                        (st.boost, false)
                    };
                    let u = Uniform {
                        offset: d.offset,
                        view: self.view,
                        scale: self.scale,
                        tile_size: d.tile_size,
                        phase: self.phase(),
                        stroke: st.stroke,
                        fill: st.fill,
                        pcolor: st.pattern_color,
                        boost,
                        pattern: st.pattern,
                        flags: u32::from(st.cut) | (u32::from(edges) << 1),
                        tier: st.tier,
                        offset_lo: d.offset_lo,
                        ext_px: RASTER_EXT_PX,
                        outline_px: st.outline_px(self.ppp),
                        runs: [[0; 4]; 16],
                    };
                    let at = bytes.len();
                    bytes.extend_from_slice(bytemuck::bytes_of(&u));
                    bytes.resize(at + align, 0);
                    state.frame.push(Prepared {
                        dim: false,
                        ct: false,
                        drc: false,
                        hier: false,
                        group: d.group,
                        source: d.source,
                        layer: li,
                        raster,
                        uoffset: at as u32,
                        clip: d.clip,
                    });
                    count += 1;
                }
            }
        }
        if count > 0 {
            let need = bytes.len() as u64;
            if need > state.ubuf_size {
                let size = need.next_power_of_two();
                let (buf, bind) = make_ubuf(device, &state.ulayout, size);
                state.ubuf = buf;
                state.ubind = bind;
                state.ubuf_size = size;
            }
            queue.write_buffer(&state.ubuf, 0, &bytes);
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let Some(state) = resources.get::<GpuState>() else {
            return;
        };
        let vp = info.viewport_in_pixels();
        let clip = info.clip_rect_in_pixels();
        for p in &state.frame {
            if p.dim {
                let (x0, y0) = (vp.left_px.max(clip.left_px), vp.top_px.max(clip.top_px));
                let x1 = (vp.left_px + p.clip[2]).min(clip.left_px + clip.width_px);
                let y1 = (vp.top_px + p.clip[3]).min(clip.top_px + clip.height_px);
                if x1 > x0 && y1 > y0 {
                    pass.set_scissor_rect(x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32);
                    pass.set_bind_group(0, &state.ubind, &[p.uoffset]);
                    pass.set_pipeline(&state.vector);
                    pass.set_vertex_buffer(0, state.dim.slice(..));
                    pass.draw(0..6, 0..1);
                }
                continue;
            }
            let Some(tile) = state.res.tiles.get(&(p.group, p.source)) else {
                continue;
            };
            let x0 = (vp.left_px + p.clip[0]).max(clip.left_px);
            let y0 = (vp.top_px + p.clip[1]).max(clip.top_px);
            let x1 = (vp.left_px + p.clip[2]).min(clip.left_px + clip.width_px);
            let y1 = (vp.top_px + p.clip[3]).min(clip.top_px + clip.height_px);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            pass.set_scissor_rect(x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32);
            pass.set_bind_group(0, &state.ubind, &[p.uoffset]);
            if p.drc {
                if let Some((buf, n)) = &tile.drc {
                    pass.set_pipeline(&state.drc);
                    pass.set_vertex_buffer(0, buf.slice(..));
                    pass.draw(0..6, 0..*n);
                }
                continue;
            }
            if p.hier {
                if let Some((buf, n)) = &tile.hier {
                    pass.set_pipeline(&state.hier);
                    pass.set_vertex_buffer(0, buf.slice(..));
                    pass.draw(0..6, 0..*n);
                }
                continue;
            }
            if p.ct {
                if let Some((buf, n)) = &tile.ct {
                    pass.set_pipeline(&state.ctree);
                    pass.set_bind_group(1, &state.hidden.bind, &[]);
                    pass.set_vertex_buffer(0, buf.slice(..));
                    pass.draw(0..6, 0..*n);
                }
                continue;
            }
            let Some(gl) = tile.layers.get(p.layer) else {
                continue;
            };
            if p.raster {
                if let Some(bg) = &gl.raster {
                    pass.set_pipeline(&state.raster);
                    pass.set_bind_group(1, bg, &[]);
                    pass.draw(0..6, 0..1);
                }
            } else if let Some((buf, n)) = &gl.instances {
                pass.set_pipeline(&state.vector);
                pass.set_vertex_buffer(0, buf.slice(..));
                pass.draw(0..6, 0..*n);
            }
        }
        // Give the scissor back to egui's full clip.
        pass.set_scissor_rect(
            clip.left_px as u32,
            clip.top_px as u32,
            clip.width_px as u32,
            clip.height_px as u32,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_render::{FillPattern, GeometryStyle};

    #[test]
    fn the_uniform_stride_is_a_multiple_of_the_device_alignment() {
        for align in [1u64, 16, 64, 256, 512] {
            let stride = uniform_stride(UNIFORM, align);
            assert_eq!(stride % align, 0, "align {align}");
            assert!(
                stride >= UNIFORM && stride < UNIFORM + align,
                "align {align}: {stride}"
            );
            // The buffer holds a whole number of slots of that stride.
            assert_eq!(stride * UNIFORM_SLOTS % stride, 0);
        }
        assert_eq!(uniform_stride(UNIFORM, 256), 512, "368 bytes at 256");
        assert_eq!(uniform_stride(UNIFORM, 64), 384);
        assert_eq!(uniform_stride(256, 256), 256, "a size that fits stays");
        assert_eq!(uniform_stride(100, 0), 100, "no alignment is no padding");
    }

    #[test]
    #[allow(clippy::float_cmp, reason = "exact small values")]
    fn a_marker_is_one_instance_with_its_rule_and_a_bin_one_with_its_count() {
        use sc_tiles::drc::{Bin, DrcTile, Marker};
        let t = DrcTile {
            id: None,
            markers: vec![Marker {
                id: 7,
                rule: 4,
                layer: 1,
                rect: [1010, 2020, 1030, 2620],
            }],
            bin: 40_000,
            bins: vec![Bin {
                at: [1, 0],
                counts: vec![(0, 3), (3, 28)],
            }],
        };
        let v = drc_instances(&t, [1000, 2000], None);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].rect, [10.0, 20.0, 20.0, 600.0]);
        assert_eq!(v[0].meta, [4, 0]);
        assert_eq!(v[1].rect, [39_000.0, -2000.0, 40_000.0, 40_000.0]);
        assert_eq!(v[1].meta, [BIN_BIT, 31]);
        assert_eq!(std::mem::size_of::<DrcInst>(), 24);
        // The hues pack as RGBA8, four to an entry, in the order of the rule kinds.
        let d = DrcDraw {
            colors: vec![[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 0.5]],
            hidden: 0b10,
            alert: [1.0; 4],
            max_bin: 38.0,
            min_px: 20.0,
            line_px: 2.8,
            layout_dim: [0.0; 4],
            warm: [0.0; 4],
            scale: BinScale::Alert,
        };
        let base = Uniform::zeroed();
        let u = d.uniform(&base);
        assert_eq!(u.runs[0][0], 0xff00_00ff);
        assert_eq!(u.runs[0][1], 0x80ff_0000);
        assert_eq!((u.tier, u.boost, u.ext_px), (0b10, 38.0, 20.0));
    }

    /// A die of 530 µm on a grid of 40 µm: the cells of the top row and the right column are cut
    /// to the die, and a bin without markers is not drawn.
    #[test]
    fn the_bins_are_cut_to_the_die_and_an_empty_bin_is_not_drawn() {
        use sc_tiles::drc::{Bin, DrcTile};
        let die = [0, 0, 530_000, 530_000];
        let bin = |at: [i32; 2], n: u32| Bin {
            at,
            counts: if n == 0 { Vec::new() } else { vec![(0, n)] },
        };
        let t = DrcTile {
            id: None,
            markers: Vec::new(),
            bin: 40_000,
            bins: vec![
                bin([13, 13], 4),
                bin([13, 2], 1),
                bin([2, 13], 2),
                bin([1, 1], 0),
            ],
        };
        let v = drc_instances(&t, [0, 0], Some(die));
        assert_eq!(v.len(), 3, "the empty bin is left out");
        for i in &v {
            let [x, y, w, h] = i.rect;
            assert!(
                x >= 0.0 && y >= 0.0 && x + w <= 530_000.0 && y + h <= 530_000.0,
                "{:?} is outside the die",
                i.rect
            );
            assert!(w > 0.0 && h > 0.0);
        }
        assert_eq!(v[0].rect, [520_000.0, 520_000.0, 10_000.0, 10_000.0]);
        assert_eq!(v[0].meta, [BIN_BIT, 4], "the count stays");
        assert_eq!(v[1].rect, [520_000.0, 80_000.0, 10_000.0, 40_000.0]);
    }

    #[test]
    #[allow(clippy::float_cmp, reason = "exact small values")]
    fn an_edge_is_two_instances_along_the_parent_row_and_the_node_column_and_a_sink_one() {
        use sc_tiles::ctree::{CtreeTile, Point, Segment};
        let t = CtreeTile {
            id: None,
            segments: vec![Segment {
                tree: 2,
                node: 9,
                at: [100, 50, 40, 90],
                arrival: [1.0, f32::NAN, 3.0, 4.0],
            }],
            points: vec![Point {
                tree: 2,
                node: 11,
                at: [60, 70],
                arrival: [1.0; 4],
            }],
        };
        let i = ct_instances(&t, [10, 10]);
        assert_eq!(i.len(), 3);
        // The horizontal run along the row of the parent, from the node's x to the parent's.
        assert_eq!(i[0].rect, [30.0, 40.0, 60.0, 0.0]);
        // The vertical run in the column of the node, from the parent's row to the node's.
        assert_eq!(i[1].rect, [30.0, 40.0, 0.0, 40.0]);
        assert_eq!((i[0].meta, i[1].meta), ([9, 2], [9, 2]));
        // An arrival that is missing is the value the shader hides.
        assert!(i[0].arr[1] < -1.0e29 && i[0].arr[0] == 1.0 && i[0].arr[3] == 4.0);
        assert_eq!(
            (i[2].rect, i[2].meta),
            ([50.0, 60.0, 0.0, 0.0], [0x0b | SINK_BIT, 2])
        );
        assert_eq!(std::mem::size_of::<CtInst>(), 40);
    }

    /// The shader parses and validates, and has the entry points the pipelines name.
    #[test]
    fn the_shader_validates_and_has_the_clock_tree_entry_points() {
        let src = include_str!("shader.wgsl");
        let module = wgpu::naga::front::wgsl::parse_str(src).expect("the shader parses");
        let mut v = wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        );
        v.validate(&module).expect("the shader validates");
        let names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        for n in [
            "vs_rect",
            "fs_rect",
            "vs_tile",
            "fs_raster",
            "vs_ct",
            "fs_ct",
        ] {
            assert!(names.contains(&n), "{n}: {names:?}");
        }
    }

    #[test]
    fn the_uniform_of_the_layer_carries_the_scale_the_selection_and_the_switches() {
        let base = Uniform::zeroed();
        let d = CtreeDraw {
            stops: [[0.1; 4], [0.2; 4], [0.3; 4]],
            max_ps: 934.0,
            kind: 3,
            dim: 0.28,
            selection: Some((4, vec![[5, 6], [11, 14]])),
            hidden: vec![2],
            sinks: true,
            line_px: 1.0,
            layout_dim: [0.0; 4],
        };
        let u = d.uniform(&base);
        assert_eq!((u.stroke[0], u.fill[0], u.pcolor[0]), (0.1, 0.2, 0.3));
        // The selected tree is whole in `tier`; the hidden trees are not in the uniform.
        assert_eq!((u.boost, u.pattern, u.tier), (934.0, 3, 4));
        assert_eq!(u.flags, 1 | 2);
        assert_eq!((u.outline_px, u.ext_px), (0.28, 1.0));
        assert_eq!(u.runs[0], [5, 6, 11, 14]);
        // No selection: bit 1 clear. More than 32 runs: the last one covers the rest.
        let none = CtreeDraw {
            selection: None,
            ..d.clone()
        }
        .uniform(&base);
        assert_eq!(none.flags & 2, 0);
        let many: Vec<[u32; 2]> = (0..40).map(|i| [i * 10, i * 10 + 1]).collect();
        let u = CtreeDraw {
            selection: Some((0, many)),
            ..d
        }
        .uniform(&base);
        assert_eq!(u.runs[15], [300, 301, 310, 391]);
    }

    /// The alpha of the hatch in the tests.
    const H: f32 = crate::view_style::OBSTRUCTION_HATCH_ALPHA_DARK;

    fn metal() -> GeometryStyle {
        GeometryStyle {
            fill: egui::Color32::from_rgba_unmultiplied(40, 120, 200, 30),
            pattern: FillPattern::Diagonal,
            pattern_color: egui::Color32::from_rgb(40, 120, 200),
            ..GeometryStyle::outline(egui::Color32::from_rgb(80, 160, 255))
        }
    }

    #[test]
    fn pins_are_painted_above_obstructions_and_macros_below_every_technology_layer() {
        let at = |k: Kind| PAINT.iter().position(|s| ORDER[*s] == k).unwrap();
        // Within a group: the obstructions, then the pins, then the wires.
        assert!(at(Kind::Obstructions) < at(Kind::Pins));
        assert!(at(Kind::Pins) < at(Kind::Wires));
        assert!(at(Kind::Macros) < at(Kind::Instances));
        // Every slot is painted once.
        let mut once = PAINT.to_vec();
        once.sort_unstable();
        assert_eq!(once, (0..SLOTS).collect::<Vec<_>>());
        // The placement group, which holds the macros, is painted before every technology layer.
        for g in [0u16, 1, 12, 4000] {
            assert!(super::super::group_rank(sc_tiles::PLACEMENT) < super::super::group_rank(g));
        }
        let g = metal();
        // The obstruction reaches the GPU style as a sparse cross at the alpha of the token.
        let o = tech_style(Kind::Obstructions, &g, H);
        assert_eq!(o.pattern, pattern_number(FillPattern::Cross));
        assert_eq!(o.tier, 2);
        assert!(
            (o.pattern_color[3] - H).abs() < 0.01,
            "{:?}",
            o.pattern_color
        );
        // The obstruction has no fill; the pin is solid.
        assert_eq!(tech_style(Kind::Obstructions, &g, H).fill[3], 0.0);
        assert_eq!(
            tech_style(Kind::Pins, &g, H).fill,
            tech_style(Kind::Pins, &g, H).stroke
        );
    }

    #[test]
    fn the_look_follows_the_kind_on_a_layer() {
        let g = metal();
        let diagonal = pattern_number(FillPattern::Diagonal);
        // A wire keeps the translucent fill and the pattern of the routing direction.
        let wire = tech_style(Kind::Wires, &g, H);
        assert_eq!(wire.pattern, diagonal);
        assert!(wire.fill[3] > 0.0 && wire.fill[3] < 0.3, "{:?}", wire.fill);
        assert_eq!(wire.stroke, rgba(g.stroke.color));
        assert!(!wire.cut);
        // A pin is filled with the outline colour and has no pattern.
        let pin = tech_style(Kind::Pins, &g, H);
        assert_eq!((pin.pattern, pin.fill), (0, pin.stroke));
        // An obstruction is crossed.
        assert_eq!(
            tech_style(Kind::Obstructions, &g, H).pattern,
            pattern_number(FillPattern::Cross)
        );
        // The cut layer is an outline and a cross with no fill; an enclosure is a patch of its
        // metal with the pattern of the metal.
        assert_eq!(tech_style(Kind::Vias, &g, H).pattern, 0);
        assert_eq!(tech_style(Kind::ViaBelow, &g, H).pattern, diagonal);
        let cut = tech_style(
            Kind::Vias,
            &GeometryStyle {
                cut: true,
                fill: egui::Color32::TRANSPARENT,
                pattern: FillPattern::None,
                ..g
            },
            H,
        );
        assert!(cut.cut && cut.pattern == 0 && cut.fill[3] == 0.0);
    }

    /// Test mirror of `fs_rect` for a plain rectangle of `size` pixels: the premultiplied colour
    /// of the pixel with its centre at `p` inside it (fill, then the outline over it).
    fn vector_pixel(st: &LayerStyle, p: [f32; 2], size: [f32; 2]) -> [f32; 4] {
        let over = |dst: [f32; 4], c: [f32; 4]| {
            let a = c[3];
            [
                c[0] * a + dst[0] * (1.0 - a),
                c[1] * a + dst[1] * (1.0 - a),
                c[2] * a + dst[2] * (1.0 - a),
                a + dst[3] * (1.0 - a),
            ]
        };
        let mut col = over([0.0; 4], st.fill);
        let d = p[0].min(size[0] - p[0]).min(p[1]).min(size[1] - p[1]);
        if d < OUTLINE_PX {
            col = over(col, st.stroke);
        }
        col
    }

    /// Test mirror of `fs_raster` inside a cluster (all neighbours the same, no edge): the
    /// premultiplied colour of a sample of coverage `cov`.
    fn raster_pixel(st: &LayerStyle, cov: f32, gain: f32) -> [f32; 4] {
        let a = (cov * gain).clamp(0.0, 1.0) * st.stroke[3];
        [st.stroke[0] * a, st.stroke[1] * a, st.stroke[2] * a, a]
    }

    /// The mean premultiplied colour of a grid of abutting `cell` pixel rectangles.
    fn vector_mean(st: &LayerStyle, cell: [f32; 2]) -> [f32; 4] {
        let (nx, ny) = (24usize, 24usize);
        let (w, h) = (cell[0] * nx as f32, cell[1] * ny as f32);
        let mut sum = [0.0f64; 4];
        let mut n = 0usize;
        for j in 0..h.floor() as usize {
            for i in 0..w.floor() as usize {
                let (x, y) = (i as f32 + 0.5, j as f32 + 0.5);
                let (cx, cy) = ((x / cell[0]).floor(), (y / cell[1]).floor());
                let p = [x - cx * cell[0], y - cy * cell[1]];
                let c = vector_pixel(st, p, cell);
                for k in 0..4 {
                    sum[k] += f64::from(c[k]);
                }
                n += 1;
            }
        }
        sum.map(|v| (v / n as f64) as f32)
    }

    fn worst_relative_difference(a: [f32; 4], b: [f32; 4]) -> f32 {
        (0..4)
            .map(|k| (a[k] - b[k]).abs() / a[k].max(b[k]).max(1e-3))
            .fold(0.0, f32::max)
    }

    #[test]
    fn effective_alpha_is_the_fill_plus_the_outline_share() {
        // A big rectangle is its fill; a rectangle of two outlines across is all outline.
        assert!((effective_alpha(0.18, 1.0, 1000.0, 1000.0) - 0.18).abs() < 0.01);
        assert_eq!(effective_alpha(0.18, 1.0, 2.0, 50.0), 1.0);
        assert_eq!(effective_alpha(0.18, 1.0, 1.0, 1.0), 1.0);
        // 10 x 20: the inside is 8 x 18 of 200, so 0.28 is outline; 0.18 + 0.82 * 0.28.
        let a = effective_alpha(0.18, 1.0, 10.0, 20.0);
        assert!((a - (0.18 + 0.82 * 0.28)).abs() < 1e-5, "{a}");
        // An outline with half the alpha adds half as much.
        let h = effective_alpha(0.18, 0.5, 10.0, 20.0);
        assert!((h - (0.18 + 0.28 * 0.5 * 0.82)).abs() < 1e-5, "{h}");
        // No outline, no gain over the fill; never above one or below the fill.
        assert_eq!(effective_alpha(0.3, 0.0, 10.0, 10.0), 0.3);
        assert!((0.0..=1.0).contains(&effective_alpha(1.0, 1.0, 0.0, 0.0)));
    }

    #[test]
    fn a_raster_of_touching_cells_has_the_mean_colour_of_their_vectors() {
        use crate::view_style::{LayerScheme, resolve};
        for dark in [true, false] {
            for scheme in [LayerScheme::Generated, LayerScheme::Classic] {
                let st = placement_styles(&resolve(&[], dark, scheme))[3];
                assert!(st.fill[3] < st.stroke[3], "the cell box is translucent");
                let mut today_differs = false;
                for cell in [
                    [3.0f32, 6.0],
                    [6.0, 12.0],
                    [8.0, 16.0],
                    [12.5, 25.0],
                    [30.0, 40.0],
                ] {
                    let vector = vector_mean(&st, cell);
                    // One DBU is one pixel here, the cell has the size of the cell in DBU.
                    let (gain, _) = raster_gain(
                        &st,
                        Some([(cell[0] * 100.0) as u32, (cell[1] * 100.0) as u32]),
                        0.01,
                    );
                    let new = raster_pixel(&st, 1.0, gain);
                    let d = worst_relative_difference(vector, new);
                    assert!(d <= 0.10, "{cell:?} dark {dark}: {vector:?} {new:?} ({d})");
                    // The gain of the raster before this rule: the boost alone.
                    let old = raster_pixel(&st, 1.0, st.boost);
                    today_differs |= worst_relative_difference(vector, old) > 0.10;
                }
                assert!(today_differs, "the old alpha is a solid mass for big cells");
            }
        }
    }

    #[test]
    fn raster_gain_keeps_the_boost_of_a_solid_style_and_draws_edges_only_for_visible_outlines() {
        use crate::view_style::{LayerScheme, resolve};
        let style = resolve(&[], true, LayerScheme::Generated);
        let pins = placement_styles(&style)[4];
        assert_eq!(
            raster_gain(&pins, Some([100, 100]), 0.1),
            (pins.boost, false)
        );
        let cell = placement_styles(&style)[3];
        // Without a size, or with a cut: the boost.
        assert_eq!(raster_gain(&cell, None, 1.0), (cell.boost, false));
        // A cell of 1 px: all outline, no edges; of 40 px: the fill plus the outline share.
        let (tiny, edges) = raster_gain(&cell, Some([1, 1]), 1.0);
        assert!(tiny >= 0.99 && !edges);
        let (big, edges) = raster_gain(&cell, Some([40, 40]), 1.0);
        assert!(big < 0.4 && edges, "{big}");
    }

    #[test]
    fn cut_row_shows_the_enclosures_in_the_metal_colour() {
        use crate::view_style::{LayerScheme, catalog_of, resolve};
        let meta = sc_tiles::route::ClientMeta {
            dbu_per_micron: None,
            cid: "ab".repeat(32),
            world: World {
                origin: [0, 0],
                log2_side: 10,
                zmax: 2,
            },
            die: None,
            groups: vec![0, 1, 2, 3, 4, sc_tiles::PLACEMENT],
            tech: ["met1", "via1", "met2", "via2", "met3"]
                .map(String::from)
                .to_vec(),
            tech_cut: vec![false, true, false, true, false],
            tech_dir: vec![
                sc_tiles::TechDirection::Horizontal,
                sc_tiles::TechDirection::None,
                sc_tiles::TechDirection::Vertical,
                sc_tiles::TechDirection::None,
                sc_tiles::TechDirection::Horizontal,
            ],
            tech_routing: vec![true, false, true, false, true],
            tech_kinds: Vec::new(),
            sizes: Vec::new(),
            counts: Vec::new(),
            group_bytes: Vec::new(),
            notes: Vec::new(),
        };
        let st = resolve(&catalog_of(&meta), true, LayerScheme::Generated);
        let look = |group: u16, kind: Kind| {
            group_style(
                &st.technologies,
                &st.unknown,
                &meta.tech_routing,
                group,
                kind,
                H,
            )
        };
        let of = |layer: u32, kind: Kind| tech_style(kind, &st.technology(layer), H);
        // Below the cut on via1 is met1, above is met2; on via2 met2 and met3.
        assert_eq!(
            enclosure_metal(&meta.tech_routing, 1, Kind::ViaBelow),
            Some(0)
        );
        assert_eq!(
            enclosure_metal(&meta.tech_routing, 1, Kind::ViaAbove),
            Some(2)
        );
        assert_eq!(
            enclosure_metal(&meta.tech_routing, 3, Kind::ViaBelow),
            Some(2)
        );
        assert_eq!(
            enclosure_metal(&meta.tech_routing, 3, Kind::ViaAbove),
            Some(4)
        );
        // Nothing above the top cut layer.
        assert_eq!(enclosure_metal(&meta.tech_routing, 5, Kind::ViaAbove), None);
        // The enclosures take the colour and the pattern of their metal, which differ per metal;
        // the cut itself is the outline and cross of the cut layer.
        let (below, above) = (look(1, Kind::ViaBelow), look(1, Kind::ViaAbove));
        assert_eq!(below, of(0, Kind::ViaBelow));
        assert_eq!(above, of(2, Kind::ViaAbove));
        assert_ne!(
            below.pattern, above.pattern,
            "met1 and met2 run in other directions"
        );
        assert_ne!(below.stroke, above.stroke);
        assert_eq!(look(3, Kind::ViaBelow), of(2, Kind::ViaBelow));
        assert_eq!(look(3, Kind::ViaAbove), of(4, Kind::ViaAbove));
        let cut = look(1, Kind::Vias);
        assert!(cut.cut && cut.pattern == 0);
        // The enclosure of a cut with no metal listed falls back to the cut layer's own style
        // (no table of routing layers: the unknown layer or the cut).
        assert_eq!(
            group_style(&st.technologies, &st.unknown, &[], 1, Kind::ViaBelow, H),
            of(1, Kind::ViaBelow)
        );
    }

    #[test]
    fn pattern_numbers_are_the_order_of_all_and_the_shader_has_a_case_for_each() {
        let src = include_str!("shader.wgsl");
        for (i, p) in FillPattern::ALL.iter().enumerate() {
            assert_eq!(pattern_number(*p) as usize, i);
            if i > 0 {
                assert!(src.contains(&format!("case {i}u:")), "no case for {p:?}");
            }
        }
        assert_eq!(FillPattern::ALL.len(), 11);
    }

    #[test]
    fn the_shader_constants_are_those_of_the_raster() {
        let src = include_str!("shader.wgsl");
        assert!(src.contains(&format!("const RASTER_PX: f32 = {RASTER}.0;")));
    }

    /// The shader parses and validates (no GPU needed), so a typo fails here and not at start.
    #[test]
    fn the_shader_is_valid_wgsl() {
        use egui_wgpu::wgpu::naga;
        let module = naga::front::wgsl::parse_str(include_str!("shader.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
        // The uniform is 368 bytes (112 and the 16 runs of the clock tree layer): the struct of the shader and the one of the CPU agree.
        assert_eq!(std::mem::size_of::<Uniform>(), 368);
        assert_eq!(std::mem::offset_of!(Uniform, offset_lo), 96);
        assert_eq!(std::mem::offset_of!(Uniform, ext_px), 104);
        // The offsets of the vectors and of the trailing scalars are those of the shader struct.
        assert_eq!(std::mem::offset_of!(Uniform, phase), 24);
        assert_eq!(std::mem::offset_of!(Uniform, stroke), 32);
        assert_eq!(std::mem::offset_of!(Uniform, fill), 48);
        assert_eq!(std::mem::offset_of!(Uniform, pcolor), 64);
        assert_eq!(std::mem::offset_of!(Uniform, boost), 80);
        assert_eq!(std::mem::offset_of!(Uniform, tier), 92);
        assert_eq!(std::mem::offset_of!(Uniform, runs), 112);
    }

    /// The world pixel of the fragment at window pixel `f`, reduced by the common period.
    fn world_px(phase: [f32; 2], f: [f32; 2]) -> [f64; 2] {
        let p = sc_render::PHASE_PERIOD;
        [
            (f64::from(f[0]) + f64::from(phase[0])).rem_euclid(p),
            (f64::from(f[1]) + f64::from(phase[1])).rem_euclid(p),
        ]
    }

    /// Distance on the circle of the period.
    fn wrap_distance(a: f64, b: f64) -> f64 {
        let p = sc_render::PHASE_PERIOD;
        let d = (a - b).rem_euclid(p);
        d.min(p - d)
    }

    #[test]
    fn the_pattern_phase_is_stable_to_a_fraction_of_a_pixel_at_far_coordinates() {
        // A die of 2^30 DBU shown at the finest level (zmax 16: a tile is 2^14 DBU and 512
        // pixels) and magnified; the camera sits far from the origin.
        let view = [1500.0, 900.0];
        let origin = [320.0, 64.0];
        for scale in [512.0 / 16384.0, 4.0 * 512.0 / 16384.0, 1.0, 40.0, 1000.0] {
            let centre = [1_073_000_000.123_f64, 1_072_900_000.456_f64];
            let a = pattern_phase(centre, scale, view, origin);
            // Panning the camera by `d` pixels moves the world under a fixed window pixel by
            // `d`: the phase follows to better than a hundredth of a pixel.
            for d in [1.0_f64, 7.25, 119.5, 1000.75] {
                let moved = [centre[0] + d / f64::from(scale), centre[1]];
                let b = pattern_phase(moved, scale, view, origin);
                let want = world_px(a, [100.0, 50.0])[0] + d;
                let got = world_px(b, [100.0, 50.0])[0];
                assert!(
                    wrap_distance(got, want) < 0.01,
                    "scale {scale} pan {d}: {got} {want}"
                );
                // The vertical coordinate does not move.
                assert!(
                    wrap_distance(world_px(b, [100.0, 50.0])[1], world_px(a, [100.0, 50.0])[1])
                        < 0.01
                );
            }
            // Two fragments one tile apart (512 px) agree on the world pixel difference, so a
            // pattern is seamless across tiles.
            let (p0, p1) = (world_px(a, [10.0, 5.0]), world_px(a, [10.0 + 512.0, 5.0]));
            assert!(wrap_distance(p1[0] - p0[0], 512.0) < 1e-3);
        }
        // The check can fail: a phase that ignored the centre would not follow the pan.
        let fixed = pattern_phase([0.0, 0.0], 1.0, view, origin);
        let a = world_px(fixed, [100.0, 50.0])[0] + 7.0;
        let b = world_px(pattern_phase([7.0, 0.0], 1.0, view, origin), [100.0, 50.0])[0];
        assert!(wrap_distance(a, b) < 0.01);
        assert!(wrap_distance(world_px(fixed, [100.0, 50.0])[0], a) > 1.0);
    }

    /// Test mirror of the shader along one axis: the span in pixels of a tile quad, `ext` past
    /// the tile on both sides. The position is the offset plus its low part plus the point in
    /// the tile, times the scale, from the viewport centre (`flip` for y, which grows upwards).
    fn quad_span(
        off: f32,
        lo: f32,
        size: f32,
        scale: f32,
        view: f32,
        flip: bool,
        ext: f32,
    ) -> (f32, f32) {
        let at = |local: f32| {
            let p = ((local + off) + lo) * scale;
            view * 0.5 + if flip { -p } else { p }
        };
        let (a, b) = (at(0.0), at(size));
        (a.min(b) - ext, a.max(b) + ext)
    }

    /// The formulas before the seams were fixed (01bcb0e31): the viewport as `round(ppp * size)`
    /// for the shader, an unrounded size for the scissors, a scissor edge cut with `round`, and
    /// no reach of the quad past its tile.
    fn old_clip(ab: [i64; 4], center: [f64; 2], pxd: f64, view_px: [f64; 2]) -> [i32; 4] {
        let sx = |wx: i64| view_px[0] / 2.0 + (wx as f64 - center[0]) * pxd;
        let sy = |wy: i64| view_px[1] / 2.0 - (wy as f64 - center[1]) * pxd;
        [
            sx(ab[0]).round().clamp(0.0, view_px[0]) as i32,
            sy(ab[3]).round().clamp(0.0, view_px[1]) as i32,
            sx(ab[2]).round().clamp(0.0, view_px[0]) as i32,
            sy(ab[1]).round().clamp(0.0, view_px[1]) as i32,
        ]
    }

    /// One configuration of the seam test.
    struct SeamCase {
        ppp: f32,
        rect: egui::Rect,
        side: i64,
        tile_px: f64,
        centre: [f64; 2],
    }

    /// The violations of the seam rule along x and along y over the row and the column of tiles
    /// that the case shows, with the real code (`old` false) or the old formulas: the integer
    /// scissors of neighbours must abut (no gap, no overlap), and the quad of each tile must hold
    /// every pixel centre of its scissor.
    fn seam_violations(c: &SeamCase, old: bool) -> [usize; 2] {
        let (_, size) = viewport_px(c.rect, c.ppp);
        let rounded = [f64::from(size[0]), f64::from(size[1])];
        let (quad_view, clip_view, ext) = if old {
            let unrounded = [
                f64::from(c.rect.width()) * f64::from(c.ppp),
                f64::from(c.rect.height()) * f64::from(c.ppp),
            ];
            ([unrounded[0].round(), unrounded[1].round()], unrounded, 0.0)
        } else {
            (rounded, rounded, RASTER_EXT_PX)
        };
        let pxd = c.tile_px / c.side as f64;
        let mut bad = [0usize; 2];
        for axis in 0..2 {
            let view = rounded[axis];
            let first = ((c.centre[axis] - view / 2.0 / pxd) / c.side as f64).floor() as i64 - 1;
            let count = (view / c.tile_px).ceil() as i64 + 3;
            let mut prev: Option<[i32; 4]> = None;
            for k in first..first + count {
                // The tile k along this axis, tile 3 along the other.
                let mut ab = [3 * c.side, 3 * c.side, 4 * c.side, 4 * c.side];
                ab[axis] = k * c.side;
                ab[axis + 2] = (k + 1) * c.side;
                let clip = if old {
                    old_clip(ab, c.centre, pxd, clip_view)
                } else {
                    crate::tiles::clip_px(ab, c.centre, pxd, clip_view)
                };
                // x: the left edge is clip[0] and the right clip[2]; y: top clip[1], bottom clip[3].
                if let Some(p) = prev {
                    let abut = if axis == 0 {
                        p[2] == clip[0]
                    } else {
                        p[1] == clip[3]
                    };
                    bad[axis] += usize::from(!abut);
                }
                prev = Some(clip);
                let (hi, lo) = crate::tiles::split_offset(ab, c.centre);
                let (s0, s1) = if axis == 0 {
                    (clip[0], clip[2])
                } else {
                    (clip[1], clip[3])
                };
                if s1 <= s0 {
                    continue;
                }
                let span = quad_span(
                    hi[axis],
                    lo[axis],
                    c.side as f32,
                    pxd as f32,
                    quad_view[axis] as f32,
                    axis == 1,
                    ext,
                );
                let covers = span.0 <= s0 as f32 + 0.5 && s1 as f32 - 0.5 < span.1;
                bad[axis] += usize::from(!covers);
            }
        }
        bad
    }

    #[test]
    fn the_viewport_is_the_one_egui_gives_the_callback() {
        for (x, w, ppp) in [
            (100.2_f32, 500.3_f32, 2.0_f32),
            (13.7, 801.6, 1.0),
            (0.4, 333.3, 1.5),
            (250.5, 640.25, 2.0),
        ] {
            let rect = egui::Rect::from_min_size(egui::pos2(x, 31.3), egui::vec2(w, 400.4));
            let info = egui::PaintCallbackInfo {
                viewport: rect,
                clip_rect: rect,
                pixels_per_point: ppp,
                screen_size_px: [4000, 3000],
            };
            let v = info.viewport_in_pixels();
            let (o, s) = viewport_px(rect, ppp);
            assert_eq!(
                [o[0], o[1]],
                [v.left_px as f32, v.top_px as f32],
                "{rect:?} {ppp}"
            );
            assert_eq!(
                [s[0], s[1]],
                [v.width_px as f32, v.height_px as f32],
                "{rect:?} {ppp}"
            );
        }
        // The size is not the rounded size: the check can fail on that formula.
        let rect = egui::Rect::from_min_size(egui::pos2(100.4, 0.0), egui::vec2(500.2, 10.0));
        assert_ne!(viewport_px(rect, 1.0).1[0], (500.2_f32).round());
    }

    #[test]
    fn neighbouring_tiles_meet_at_one_pixel_edge_on_both_axes() {
        const {
            assert!(
                RASTER_EXT_PX >= 1.0,
                "the quad reaches at least a pixel past its tile"
            );
        }
        let rects = [
            (0.4_f32, 33.7_f32, 800.3_f32, 400.6_f32),
            (100.2, 20.0, 1233.6, 777.7),
            (250.7, 5.5, 640.25, 509.1),
        ];
        let (mut cases, mut old_bad) = (0usize, [0usize; 2]);
        for ppp in [1.0_f32, 1.5, 2.0] {
            for (x, y, w, h) in rects {
                let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
                // Tile sides are powers of two; a level is drawn at 256 to 512 pixels a tile.
                for side in [1_i64 << 10, 1 << 14, 1 << 16] {
                    for i in 0..10 {
                        let tile_px = 256.0 + f64::from(i) * 256.0 / 9.0 + 0.37 * f64::from(i % 2);
                        for pan in 0..24 {
                            let step = f64::from(pan) * 0.0731 * side as f64;
                            let centre = [1_000_003.123 + step, 700_000.456 - step * 0.613];
                            let c = SeamCase {
                                ppp,
                                rect,
                                side,
                                tile_px,
                                centre,
                            };
                            assert_eq!(
                                seam_violations(&c, false),
                                [0, 0],
                                "{pan} {tile_px} {side} {rect:?} {ppp}"
                            );
                            let o = seam_violations(&c, true);
                            old_bad = [old_bad[0] + o[0], old_bad[1] + o[1]];
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 3 * 3 * 3 * 10 * 24);
        // The test can fail: with the formulas before the fix both axes leave pixels uncovered.
        assert!(old_bad[0] > 0 && old_bad[1] > 0, "{old_bad:?}");
    }

    #[test]
    fn placement_styles_come_from_the_roles() {
        let style = crate::view_style::resolve(&[], true, crate::view_style::LayerScheme::Classic);
        let s = placement_styles(&style);
        // Rows are outlines, blockages carry the backward diagonal, pins are solid.
        assert_eq!(s[0].pattern, 0);
        assert_eq!(s[1].pattern, pattern_number(FillPattern::ReverseDiagonal));
        assert_eq!(s[4].fill, s[4].stroke);
        assert_eq!(
            s[3].stroke,
            rgba(style.object(sc_render::ObjectRole::Cell).stroke.color)
        );
        assert_eq!(ORDER[2], Kind::Macros);
        // The I/O cells have the macro look (opaque canvas fill, dots, outline) in the colour of
        // the role of their own.
        let io = s[ORDER.iter().position(|k| *k == Kind::IoCells).unwrap()];
        let io_role = style.object(sc_render::ObjectRole::Io);
        assert_eq!(io.stroke, rgba(io_role.stroke.color));
        assert_eq!(io.pattern, pattern_number(FillPattern::DotsDense));
        assert_eq!(io.pattern, s[2].pattern);
        assert_ne!(io.stroke, s[2].stroke);
        assert!((io.fill[3] - 1.0).abs() < 1e-6);
        assert!((io.outline_px(1.0) - 1.5).abs() < 1e-6);
    }

    /// The colour of one pixel of a rectangle of `st`, as the shader makes it: the fill over the
    /// destination, then the pattern, then the outline (`outline_px` wide) when the pixel is at
    /// `edge` pixels from the border. `dst` is premultiplied, as is the blend of the pipeline.
    fn shade(
        st: &LayerStyle,
        dst: [f32; 4],
        pattern_coverage: f32,
        edge: f32,
        ppp: f32,
    ) -> [f32; 4] {
        let over = |dst: [f32; 4], rgb: [f32; 3], a: f32| {
            [
                rgb[0] * a + dst[0] * (1.0 - a),
                rgb[1] * a + dst[1] * (1.0 - a),
                rgb[2] * a + dst[2] * (1.0 - a),
                a + dst[3] * (1.0 - a),
            ]
        };
        let mut col = over([0.0; 4], [st.fill[0], st.fill[1], st.fill[2]], st.fill[3]);
        let p = st.pattern_color;
        col = over(col, [p[0], p[1], p[2]], p[3] * pattern_coverage);
        if edge < st.outline_px(ppp) {
            col = over(
                col,
                [st.stroke[0], st.stroke[1], st.stroke[2]],
                st.stroke[3],
            );
        }
        // The pipeline blends the rectangle (premultiplied) over what is there.
        [
            col[0] + dst[0] * (1.0 - col[3]),
            col[1] + dst[1] * (1.0 - col[3]),
            col[2] + dst[2] * (1.0 - col[3]),
            col[3] + dst[3] * (1.0 - col[3]),
        ]
    }

    #[test]
    fn macro_fill_is_opaque_over_rows() {
        use crate::view_style::{LayerScheme, resolve};
        for dark in [true, false] {
            for scheme in [LayerScheme::Generated, LayerScheme::Classic] {
                let style = resolve(&[], dark, scheme);
                let s = placement_styles(&style);
                let (macros, cell) = (s[2], s[3]);
                // A row pixel under the macro: the row colour, translucent, on the canvas.
                let canvas = rgba(style.background);
                let row_colour = [0.9, 0.2, 0.2];
                let row_alpha = 0.5;
                let dst = [
                    row_colour[0] * row_alpha + canvas[0] * (1.0 - row_alpha),
                    row_colour[1] * row_alpha + canvas[1] * (1.0 - row_alpha),
                    row_colour[2] * row_alpha + canvas[2] * (1.0 - row_alpha),
                    1.0,
                ];
                // Inside the macro, between two dots (no pattern, no outline): exactly the
                // canvas colour, none of the row.
                let inside = shade(&macros, dst, 0.0, 10.0, 1.0);
                assert!((inside[3] - 1.0).abs() < 1e-6);
                for k in 0..3 {
                    assert!(
                        (inside[k] - canvas[k]).abs() < 1e-6,
                        "{dark} {scheme:?} {inside:?}"
                    );
                    assert!((inside[k] - dst[k]).abs() > 1e-3, "the row must not show");
                }
                // On a dot: the signature colour. On the outline: the signature colour.
                let near = |a: [f32; 4], b: [f32; 4]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-6);
                assert!(near(
                    shade(&macros, dst, 1.0, 10.0, 1.0),
                    macros.pattern_color
                ));
                assert!(near(shade(&macros, dst, 0.0, 0.5, 1.0), macros.stroke));
                // The outline is 1.5 points: 1.5 pixels on a 1x screen, 3 on a 2x one; a cell box keeps
                // one pixel.
                assert!((macros.outline_px(1.0) - 1.5).abs() < 1e-6);
                assert!((macros.outline_px(2.0) - 3.0).abs() < 1e-6);
                assert!((cell.outline_px(2.0) - 1.0).abs() < 1e-6);
                // On a 2x screen a pixel 2 from the border is on the outline, on a 1x one not.
                assert!(near(shade(&macros, dst, 0.0, 2.0, 2.0), macros.stroke));
                assert!(!near(shade(&macros, dst, 0.0, 2.0, 1.0), macros.stroke));
                // The check can fail: a translucent cell box lets the row show through, so its
                // pixel is not the canvas colour.
                let through = shade(&cell, dst, 0.0, 10.0, 1.0);
                assert!((0..3).any(|k| (through[k] - canvas[k]).abs() > 1e-3));
                assert!(cell.fill[3] < 1.0 && (macros.fill[3] - 1.0).abs() < 1e-6);
                assert_ne!(macros.pattern, 0);
                assert_eq!(macros.pattern, pattern_number(FillPattern::DotsDense));
            }
        }
    }
}

#[cfg(test)]
mod hier_instance_tests {
    use super::*;
    use sc_tiles::hier::{DIMMED, HCell, HierTile, MACRO, SELECTED};

    #[test]
    fn the_class_of_a_cell_keeps_its_hue_and_the_selected_dimmed_and_macro_bits() {
        let t = HierTile {
            cells: vec![
                HCell {
                    class: 3 | SELECTED,
                    rect: [0, 0, 10, 10],
                },
                HCell {
                    class: 5 | DIMMED,
                    rect: [20, 0, 30, 10],
                },
                HCell {
                    class: 7 | MACRO | SELECTED,
                    rect: [40, 0, 50, 10],
                },
            ],
            ..HierTile::default()
        };
        let v = hier_instances(&t, [0, 0], None);
        let word = |i: usize| v[i].meta[0];
        assert_eq!(word(0) & 0xf, 3);
        assert_eq!((word(0) >> 4) & 1, 1, "selected");
        assert_eq!((word(1) >> 5) & 1, 1, "outside the selection");
        assert_eq!(word(1) & 0xf, 5, "the hue stays");
        assert_eq!(word(2) & 0xf, 7);
        assert_ne!(word(2) & HIER_MACRO, 0);
        assert_eq!(word(0) & HIER_MACRO, 0);
    }

    /// A bin of a tile that is not at the origin is drawn in its own tile: its place is the corner
    /// of the tile plus its column and row times the bin edge, after the encode and decode of the
    /// served blob.
    #[test]
    fn a_bin_of_a_far_tile_is_drawn_inside_its_own_tile() {
        let t = HierTile {
            bin: 10,
            bins: vec![sc_tiles::hier::HBin {
                at: [2, 3],
                class: 4,
                cover: 200,
            }],
            ..HierTile::default()
        };
        let blob = sc_tiles::hier::encode(&t).unwrap();
        let t = sc_tiles::hier::decode(&blob, &sc_tiles::Limits::default()).unwrap();
        let v = hier_instances(&t, [1000, 2000], None);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].rect, [20.0, 30.0, 10.0, 10.0], "relative to the tile");
        // The die is in design coordinates: a die that holds the tile keeps the bin.
        let v = hier_instances(&t, [1000, 2000], Some([0, 0, 5000, 5000]));
        assert_eq!(v[0].rect, [20.0, 30.0, 10.0, 10.0]);
        // A die that ends before the bin drops it.
        assert_eq!(
            hier_instances(&t, [1000, 2000], Some([0, 0, 1015, 5000])).len(),
            0
        );
    }
}
