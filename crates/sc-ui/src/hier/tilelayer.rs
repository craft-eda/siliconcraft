//! The hierarchy layer on the canvas: the name of its tile group, what the GPU draws it with, the
//! outline and label of the selected hierarchies, the tip of the hierarchy under the pointer and the
//! legend of the colours.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    reason = "the short names of screen geometry; lines of a tip are a few"
)]

use egui::{Color32, Pos2, Rect, Vec2};

use super::{Hier, Uncoloured};
use crate::kit::hud::Flow;
use crate::kit::overlay::Overlay;
use crate::kit::tree::LegendRow;
use crate::kit::{axis::group, mono, tokens};
use crate::model::Connected;
use crate::tiles::gpu::HierDraw;
use crate::view_style::{HIER_FILL, HIER_RASTER, OverlayStyle};

/// The strength the layout is dimmed with when the uncoloured cells are dimmed.
pub const LAYOUT_DIM: f32 = 0.55;
/// The strength of the cells outside the selection: they keep their hue at this strength.
pub const SELECTION_DIM: f32 = 0.6;

/// The tile group of the state of the server: `hier-<digest>`; none while nothing is coloured or
/// selected.
#[must_use]
pub fn group_name(h: &Hier) -> Option<String> {
    let d = &h.colours.digest;
    (!d.is_empty() && d != "0").then(|| format!("hier-{d}"))
}

fn straight(c: Color32, alpha: f32) -> [f32; 4] {
    [
        f32::from(c.r()) / 255.0,
        f32::from(c.g()) / 255.0,
        f32::from(c.b()) / 255.0,
        alpha,
    ]
}

/// What the GPU draws the layer with this frame, if it is on: the colour of a selected cell
/// without a hue (`cell`, the colour the placement draws cells in), the twelve hues, the selection
/// colour, the dimming, and the opacity of the layer.
#[must_use]
pub fn draw_params(h: &Hier, style: &OverlayStyle, cell: Color32, ppp: f32) -> Option<HierDraw> {
    group_name(h)?;
    let k = f32::from(h.opacity) / 60.0;
    let mut colors = vec![straight(cell, 1.0)];
    colors.extend(style.series.hier.iter().map(|c| straight(*c, 1.0)));
    colors.push(straight(style.selection, 1.0));
    Some(HierDraw {
        colors,
        dim: SELECTION_DIM,
        fill_alpha: (HIER_FILL * k).clamp(0.0, 1.0),
        raster_alpha: (HIER_RASTER * k).clamp(0.0, 1.0),
        min_px: 1.5 * ppp,
        line_px: ppp.max(1.0),
        // The layout is dimmed while its cells are uncoloured and dimmed, and under any selection
        // (the rest is dimmed whatever is coloured).
        layout_dim: if (h.uncoloured == Uncoloured::Dimmed && !h.colours.colours.is_empty())
            || !h.colours.selection.is_empty()
        {
            straight(style.back, LAYOUT_DIM)
        } else {
            [0.0; 4]
        },
    })
}

/// Over the layout: the box of each selected hierarchy dashed in the selection colour with its
/// label `<instance> · <module> · <cells> cells`.
pub fn over(painter: &egui::Painter, rect: Rect, c: &Connected, style: OverlayStyle) {
    let h = &c.hier;
    let ov = Overlay::new(painter, style);
    cluster_labels(painter, rect, c, style);
    for id in &h.colours.selection {
        let Some(n) = h.node(*id) else { continue };
        let Some(b) = n.bbox.and_then(|b| crate::canvas::rect_of(rect, &c.cam, b)) else {
            continue;
        };
        ov.bbox(b.expand(2.0), Some(style.selection));
        let text = format!("{} · {} · {} cells", n.name, n.module, group(n.cells));
        let w = painter
            .layout_no_wrap(text.clone(), mono(10.0), style.selection)
            .size()
            .x
            + 8.0;
        let x = b
            .left()
            .clamp(rect.left() + 4.0, (rect.right() - w - 4.0).max(rect.left()));
        let y = (b.top() - 22.0).max(rect.top() + 4.0);
        let _ = ov.label(Pos2::new(x, y), &text, Some(style.selection));
    }
}

/// The narrowest cluster, in points, that gets a label.
pub const LABEL_MIN_PX: f32 = 56.0;

/// A label at each coloured cluster in its colour: the name of the hierarchy at the area-weighted
/// centre of its cells (the centre of its box when that is not known), for those whose box is wide
/// enough on screen and that are not selected (a selected one has its own label). The larger
/// clusters are placed first and a label that would cover a placed one is dropped.
fn cluster_labels(painter: &egui::Painter, rect: Rect, c: &Connected, style: OverlayStyle) {
    let h = &c.hier;
    let ov = Overlay::new(painter, style);
    let mut rows: Vec<&super::wire::ColourRow> = h
        .colours
        .colours
        .iter()
        .filter(|r| !r.hidden && !h.colours.selection.contains(&r.node))
        .collect();
    rows.sort_by(|a, b| b.cells.cmp(&a.cells).then(a.node.cmp(&b.node)));
    let mut placed: Vec<Rect> = Vec::new();
    for r in rows {
        let Some(b) = r.bbox.and_then(|b| crate::canvas::rect_of(rect, &c.cam, b)) else {
            continue;
        };
        if b.width() < LABEL_MIN_PX {
            continue;
        }
        let centre = r
            .centre
            .and_then(|p| crate::canvas::rect_of(rect, &c.cam, [p[0], p[1], p[0], p[1]]))
            .map_or_else(|| b.center(), |q| q.center());
        let name = r.path.rsplit('/').next().unwrap_or(&r.path);
        let w = painter
            .layout_no_wrap(name.to_owned(), mono(10.0), style.text)
            .size()
            .x
            + 8.0;
        let at = Pos2::new(
            (centre.x - w / 2.0)
                .clamp(rect.left() + 4.0, (rect.right() - w - 4.0).max(rect.left())),
            (centre.y - 8.0).clamp(rect.top() + 4.0, (rect.bottom() - 20.0).max(rect.top())),
        );
        let area = Rect::from_min_size(at, Vec2::new(w, 18.0));
        if placed.iter().any(|p| p.intersects(area.expand(2.0))) {
            continue;
        }
        placed.push(area);
        let _ = ov.label(at, name, Some(style.series.hier[usize::from(r.slot) % 12]));
    }
}

/// The tip of the hierarchy under the pointer: its instance, module, cells and share of the area,
/// and what a click does.
pub fn tip(ui: &egui::Ui, rect: Rect, c: &Connected, style: OverlayStyle, pointer: Option<Pos2>) {
    let Some(p) = pointer.filter(|p| rect.contains(*p)) else {
        return;
    };
    let Some((_, node)) = c.hier.hover else {
        return;
    };
    let Some(n) = c.hier.node(node) else { return };
    let tok = tokens(ui.ctx());
    let font = mono(11.0);
    let seg = |text: String, color: Color32| (text, color);
    let lines: [Vec<(String, Color32)>; 3] = [
        vec![
            seg(n.name.clone(), tok.text_strong),
            seg(format!("  {}", n.module), tok.text_dim),
        ],
        vec![
            seg("cells ".to_owned(), tok.text_dim),
            seg(group(n.cells), tok.text),
            seg("  area ".to_owned(), tok.text_dim),
            seg(
                format!("{}%", crate::kit::tree::share_text(n.share)),
                tok.text,
            ),
        ],
        vec![seg(super::PICK_HINT.to_owned(), tok.text_dim)],
    ];
    let job = |parts: &[(String, Color32)]| {
        let mut j = egui::text::LayoutJob::default();
        for (t, col) in parts {
            j.append(t, 0.0, egui::text::TextFormat::simple(font.clone(), *col));
        }
        ui.painter().layout_job(j)
    };
    let galleys: Vec<_> = lines.iter().map(|l| job(l)).collect();
    let w = galleys.iter().map(|g| g.size().x).fold(0.0_f32, f32::max);
    let size = Vec2::new(w + 16.0, 8.0 + lines.len() as f32 * 15.0);
    let at = Pos2::new(
        (p.x + 14.0)
            .min(rect.right() - size.x - 4.0)
            .max(rect.left() + 4.0),
        (p.y + 14.0)
            .min(rect.bottom() - size.y - 4.0)
            .max(rect.top() + 4.0),
    );
    let r = Rect::from_min_size(at, size);
    let clipped = ui.painter_at(rect);
    clipped.rect(
        r,
        4.0,
        style.back.gamma_multiply(0.94),
        egui::Stroke::new(1.0, tok.divider),
        egui::StrokeKind::Inside,
    );
    for (i, g) in galleys.into_iter().enumerate() {
        clipped.galley(
            Pos2::new(
                r.left() + 8.0,
                r.top() + 4.0 + i as f32 * 15.0 + 7.5 - g.size().y / 2.0,
            ),
            g,
            tok.text,
        );
    }
}

/// The legend of the colours in the HUD flow, when it is on and something is coloured. `view` is the
/// box of the canvas in DBU and `fit` whether the whole die is in it.
pub fn hud(
    ui: &egui::Ui,
    flow: &mut Flow,
    c: &Connected,
    style: OverlayStyle,
    view: [i32; 4],
    fit: bool,
) {
    if !c.hier.legend_on {
        return;
    }
    let Some(l) = c.hier.legend(Some(view), fit) else {
        return;
    };
    let tok = tokens(ui.ctx());
    let hue = style.series.hier;
    let mut rows: Vec<LegendRow> = l
        .rows
        .iter()
        .map(|(slot, label, value)| LegendRow {
            colour: Some(hue[usize::from(*slot) % 12]),
            label: label.clone(),
            value: value.clone(),
        })
        .collect();
    if let Some((label, value)) = l.own {
        rows.push(LegendRow {
            colour: None,
            label,
            value,
        });
    }
    let _ = crate::kit::tree::legend(
        ui.painter(),
        flow,
        "Hierarchy colours",
        &l.subtitle,
        &rows,
        tok.text,
        tok.text_dim,
        style.back,
        tok.divider,
        !c.hier.colours.selection.is_empty(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hier::wire::ColourWire;
    use crate::hier::{Answer, Ask, Reply};

    #[test]
    fn the_layer_keeps_the_hues_under_a_selection_and_dims_by_strength() {
        let style = crate::view_style::overlay_style(&egui::Context::default());
        let mut h = Hier::new("c");
        assert!(draw_params(&h, &style, Color32::WHITE, 1.0).is_none());
        h.apply(
            0.0,
            "c",
            Answer {
                ask: Ask::Colour {
                    cid: "c".into(),
                    params: serde_json::json!({}),
                },
                reply: Reply::Colour(ColourWire {
                    version: 1,
                    digest: "abc".into(),
                    selection: vec![3],
                    ..ColourWire::default()
                }),
            },
        );
        assert_eq!(group_name(&h).as_deref(), Some("hier-abc"));
        let d = draw_params(&h, &style, Color32::WHITE, 1.0).unwrap();
        // The cell colour, the twelve hues and the selection colour: no colour of the dimmed class.
        assert_eq!(d.colors.len(), 14);
        assert_eq!(d.colors[0], [1.0; 4]);
        assert!((d.dim - SELECTION_DIM).abs() < f32::EPSILON);
        assert!(d.colors[1..13].iter().all(|c| c[3] > 0.99));
    }
}
