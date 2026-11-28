//! Offscreen previews of a technology stack in a layer scheme, for review without a window.
//!
//! The image is painted on the CPU with the pattern formulas of `sc_render::pattern_coverage` and
//! the composition of the tile shader (translucent fill, pattern, cut cross, one pixel outline),
//! from the tokens `view_style::resolve` gives, so it shows the look of the canvas.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "pixel coordinates and colour channels of a small preview image"
)]

use egui::Color32;
use sc_render::{FillPattern, GeometryStyle, RenderStyle, pattern_coverage_tier};

use crate::view_style::{TechnologyLayer, TechnologyLayerKind};

/// A premultiplied RGBA image.
pub struct Image {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    px: Vec<[f32; 4]>,
}

impl Image {
    fn new(width: usize, height: usize, background: Color32) -> Image {
        let c = background
            .to_srgba_unmultiplied()
            .map(|v| f32::from(v) / 255.0);
        Image {
            width,
            height,
            px: vec![[c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]]; width * height],
        }
    }

    fn over(&mut self, x: usize, y: usize, color: Color32, alpha: f32) {
        let c = color.to_srgba_unmultiplied().map(|v| f32::from(v) / 255.0);
        let a = c[3] * alpha;
        let p = &mut self.px[y * self.width + x];
        for k in 0..3 {
            p[k] = c[k] * a + p[k] * (1.0 - a);
        }
        p[3] = a + p[3] * (1.0 - a);
    }

    /// The image as 8 bit RGBA bytes.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn rgba8(&self) -> Vec<u8> {
        self.px
            .iter()
            .flat_map(|p| {
                let a = p[3].max(1e-6);
                [p[0] / a, p[1] / a, p[2] / a, p[3]]
                    .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
            })
            .collect()
    }

    /// Paints a rectangle like the tile shader does. `phase` is the pattern origin.
    fn rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, g: &GeometryStyle) {
        let (w, h) = ((x1 - x0) as f32, (y1 - y0) as f32);
        let small = w.min(h);
        for y in y0.max(0)..y1.min(self.height as i32) {
            for x in x0.max(0)..x1.min(self.width as i32) {
                let (px, py) = ((x - x0) as f32 + 0.5, (y - y0) as f32 + 0.5);
                self.over(x as usize, y as usize, g.fill, 1.0);
                if g.pattern != FillPattern::None && !g.cut && small >= 3.0 {
                    let cov =
                        pattern_coverage_tier(g.pattern, [x as f32 + 0.5, y as f32 + 0.5], g.tier);
                    self.over(x as usize, y as usize, g.pattern_color, cov);
                }
                if g.cut && small >= 5.0 {
                    let len = w.hypot(h);
                    let d1 = (px * h - py * w).abs() / len;
                    let d2 = ((w - px) * h - py * w).abs() / len;
                    let cross = (0.7 + 0.5 - d1.min(d2)).clamp(0.0, 1.0);
                    self.over(x as usize, y as usize, g.stroke.color, cross);
                }
                let d = px.min(w - px).min(py).min(h - py);
                if d < 1.0 {
                    self.over(x as usize, y as usize, g.stroke.color, 1.0);
                }
            }
        }
    }
}

/// The preview of a stack: a column per layer in stack order (bottom first), and a crossing of
/// the first metals with their cuts at the crossings.
#[must_use]
pub fn render(layers: &[TechnologyLayer], style: &RenderStyle) -> Image {
    let mut sorted: Vec<&TechnologyLayer> = layers.iter().collect();
    sorted.sort_by_key(|l| (l.stack_order, l.id));
    let column = 44usize;
    let n = sorted.len();
    let stack_w = 16 + n * column;
    let width = stack_w + 24 + 420;
    let mut img = Image::new(width, 330, style.background);
    // One column per layer: a metal as a strip along its direction, a cut as a 3 by 3 array, a
    // device layer as a block.
    for (i, l) in sorted.iter().enumerate() {
        let g = style.technology(l.id);
        let x = 8 + (i * column) as i32;
        match l.kind {
            TechnologyLayerKind::Routing => {
                img.rect(x, 20, x + column as i32 - 6, 150, &g);
            }
            TechnologyLayerKind::Cut => {
                for a in 0..3 {
                    for b in 0..3 {
                        let (cx, cy) = (x + 2 + a * 12, 24 + b * 14);
                        img.rect(cx, cy, cx + 9, cy + 9, &g);
                    }
                }
            }
            _ => img.rect(x, 20, x + column as i32 - 6, 150, &g),
        }
    }
    // The crossing: horizontal and vertical metals in stack order, cuts between them.
    let ox = stack_w as i32 + 24;
    let metals: Vec<&&TechnologyLayer> = sorted
        .iter()
        .filter(|l| l.kind == TechnologyLayerKind::Routing)
        .take(6)
        .collect();
    for (k, l) in metals.iter().enumerate() {
        let g = style.technology(l.id);
        let k = k as i32;
        let horizontal = matches!(
            l.direction,
            Some(crate::view_style::RoutingDirection::Horizontal)
        );
        if horizontal {
            img.rect(ox, 40 + 36 * (k / 2), ox + 400, 62 + 36 * (k / 2), &g);
        } else {
            img.rect(
                ox + 30 + 50 * (k / 2) + 18 * (k % 2),
                20,
                ox + 52 + 50 * (k / 2) + 18 * (k % 2),
                150,
                &g,
            );
        }
    }
    for l in sorted
        .iter()
        .filter(|l| l.kind == TechnologyLayerKind::Cut)
        .take(4)
    {
        let g = style.technology(l.id);
        let i = l.id as i32 % 4;
        img.rect(ox + 60 + 70 * i, 44, ox + 70 + 70 * i, 54, &g);
    }
    // Device layers and the sample objects: a cell, a macro, a row.
    let cell = style.object(sc_render::ObjectRole::Cell);
    let mut tinted = cell;
    tinted.fill = cell.stroke.color.gamma_multiply(0.18);
    img.rect(8, 190, 128, 230, &tinted);
    let mac = style.object(sc_render::ObjectRole::Macro);
    let mut m = mac;
    m.pattern = FillPattern::DiagonalCross;
    m.pattern_color = mac.stroke.color;
    img.rect(150, 190, 290, 290, &m);
    let mut dense = mac;
    dense.pattern = FillPattern::DotsDense;
    dense.pattern_color = mac.stroke.color;
    img.rect(310, 190, 450, 290, &dense);
    let sel = style.object(sc_render::ObjectRole::Selection);
    img.rect(
        ox,
        200,
        ox + 160,
        280,
        &GeometryStyle::outline(sel.stroke.color),
    );
    img
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view_style::{
        LayerContent, LayerScheme, RoutingDirection, TechnologyLayer, TechnologyLayerKind, resolve,
    };
    use std::fmt::Write as _;

    /// (name, kind, direction) of a stack, bottom first; the kit technology LEF is the source.
    type Stack = &'static [(&'static str, char, char)];

    /// The sky130 stack of the open PDK (`sky130_fd_sc_hd` technology LEF): wells, li1, mcon,
    /// met1 to met5 and their vias.
    pub const SKY130: Stack = &[
        ("nwell", 'd', '-'),
        ("pwell", 'd', '-'),
        ("li1", 'm', 'v'),
        ("mcon", 'c', '-'),
        ("met1", 'm', 'h'),
        ("via", 'c', '-'),
        ("met2", 'm', 'v'),
        ("via2", 'c', '-'),
        ("met3", 'm', 'h'),
        ("via3", 'c', '-'),
        ("met4", 'm', 'v'),
        ("via4", 'c', '-'),
        ("met5", 'm', 'h'),
    ];

    /// The ASAP7 stack (`asap7_tech_1x_201209.lef`): M1 to M9 and Pad with V0 to V9.
    pub const ASAP7: Stack = &[
        ("nwell", 'd', '-'),
        ("pwell", 'd', '-'),
        ("Gate", 'd', '-'),
        ("Active", 'd', '-'),
        ("V0", 'c', '-'),
        ("M1", 'm', 'v'),
        ("V1", 'c', '-'),
        ("M2", 'm', 'h'),
        ("V2", 'c', '-'),
        ("M3", 'm', 'v'),
        ("V3", 'c', '-'),
        ("M4", 'm', 'h'),
        ("V4", 'c', '-'),
        ("M5", 'm', 'v'),
        ("V5", 'c', '-'),
        ("M6", 'm', 'h'),
        ("V6", 'c', '-'),
        ("M7", 'm', 'v'),
        ("V7", 'c', '-'),
        ("M8", 'm', 'h'),
        ("V8", 'c', '-'),
        ("M9", 'm', 'v'),
        ("V9", 'c', '-'),
        ("Pad", 'm', 'h'),
    ];

    pub fn catalog(stack: Stack) -> Vec<TechnologyLayer> {
        let mut below = None;
        stack
            .iter()
            .enumerate()
            .map(|(i, (name, kind, dir))| {
                let id = i as u32;
                let layer = TechnologyLayer {
                    id,
                    name: (*name).to_owned(),
                    kind: match kind {
                        'm' => TechnologyLayerKind::Routing,
                        'c' => TechnologyLayerKind::Cut,
                        _ => TechnologyLayerKind::Masterslice,
                    },
                    direction: match dir {
                        'h' => Some(RoutingDirection::Horizontal),
                        'v' => Some(RoutingDirection::Vertical),
                        _ => None,
                    },
                    stack_order: id,
                    lower_routing_layer: if *kind == 'c' { below } else { None },
                    content: LayerContent::SourceGeometry,
                };
                if *kind == 'm' {
                    below = Some(id);
                }
                layer
            })
            .collect()
    }

    #[test]
    fn a_preview_paints_the_tokens_of_the_scheme() {
        let layers = catalog(SKY130);
        let style = resolve(&layers, true, LayerScheme::Generated);
        let img = render(&layers, &style);
        assert_eq!(img.rgba8().len(), img.width * img.height * 4);
        // The background is the token and a metal strip shows its outline colour.
        let px = img.rgba8();
        let at = |x: usize, y: usize| {
            let i = (y * img.width + x) * 4;
            [px[i], px[i + 1], px[i + 2]]
        };
        let bg = style.background.to_srgba_unmultiplied();
        assert_eq!(at(img.width - 2, 2), [bg[0], bg[1], bg[2]]);
        let met1 = style.technology(4).stroke.color.to_srgba_unmultiplied();
        // The left edge of the met1 column (index 4) is its outline.
        assert_eq!(at(8 + 4 * 44, 80), [met1[0], met1[1], met1[2]]);
        // The classic scheme paints something else.
        let classic = render(&layers, &resolve(&layers, true, LayerScheme::Classic));
        assert_ne!(classic.rgba8(), px);
    }

    /// Writes the previews of both stacks in both schemes and themes when `SC_PREVIEW_DIR` names
    /// a folder: `cargo nextest run -p sc-ui --run-ignored only write_previews`.
    #[test]
    #[ignore = "writes files for review"]
    fn write_previews() {
        let Ok(dir) = std::env::var("SC_PREVIEW_DIR") else {
            return;
        };
        std::fs::create_dir_all(&dir).unwrap();
        for (name, stack) in [("sky130", SKY130), ("asap7", ASAP7)] {
            let layers = catalog(stack);
            let mut legend = String::new();
            for (scheme, sname) in [
                (LayerScheme::Generated, "generated"),
                (LayerScheme::Classic, "classic"),
            ] {
                for (dark, tname) in [(true, "dark"), (false, "light")] {
                    let style = resolve(&layers, dark, scheme);
                    let img = render(&layers, &style);
                    let file =
                        std::fs::File::create(format!("{dir}/{name}-{sname}-{tname}.png")).unwrap();
                    let mut enc = png::Encoder::new(file, img.width as u32, img.height as u32);
                    enc.set_color(png::ColorType::Rgba);
                    enc.set_depth(png::BitDepth::Eight);
                    enc.write_header()
                        .unwrap()
                        .write_image_data(&img.rgba8())
                        .unwrap();
                    if dark {
                        writeln!(
                            legend,
                            "{sname} dark: layer, kind, direction, pattern, outline"
                        )
                        .unwrap();
                        for l in &layers {
                            let g = style.technology(l.id);
                            let c = g.stroke.color.to_srgba_unmultiplied();
                            writeln!(
                                legend,
                                "  {} {:?} {:?} {:?} #{:02x}{:02x}{:02x}",
                                l.name, l.kind, l.direction, g.pattern, c[0], c[1], c[2]
                            )
                            .unwrap();
                        }
                    }
                }
            }
            std::fs::write(format!("{dir}/{name}-legend.txt"), legend).unwrap();
        }
    }
}
