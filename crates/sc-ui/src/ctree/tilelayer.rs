//! The clock tree layer on the canvas. The tiles are the group `ctree-<build>` of the tile route,
//! and they go through the pipeline of the layout tiles: `tiles::Core` fetches them on the fetch
//! pool, keeps them in its byte-capped cache with the layout tiles, plans them with the same
//! fallback to an ancestor tile, and the GPU draws them as instanced segments and points
//! (`tiles/gpu.rs`, `vs_ct`). The per-instance data are the node, the tree and the four arrivals,
//! so the colour scale, the edge and early or late, the dimming of what is outside the selected
//! subtree (runs of node numbers in the uniform), the trees that are off and the sinks are
//! uniforms of a frame and never a new upload.
//!
//! This file has what the canvas needs around it: the parameters of a frame, the dimming of the
//! layout under the layer, the glyphs of the nodes of the cut with the selected one named, and the
//! legend of the scale.

use egui::{Painter, Rect, Vec2};

use crate::kit::overlay::Overlay;
use crate::model::Connected;
use crate::tiles::gpu::CtreeDraw;
use crate::view_style::{OverlayStyle, arrival_color};

use super::wire::{Edge, Side};
use super::{ClockTree, Mode};

/// The opacity of what is outside the selected subtree.
pub const DIMMED: f32 = 0.28;
/// The width of an edge in points (a physical pixel is thinner than the eye picks out on a
/// screen with a high pixel density).
pub const LINE_POINTS: f32 = 1.5;
/// How much the layout under the layer is dimmed.
pub const LAYOUT_DIM: f32 = 0.5;

/// Whether the layer is drawn: the trees are known and one of them is on.
#[must_use]
pub fn layer_on(ct: &ClockTree) -> bool {
    ct.build().is_some()
        && ct
            .trees
            .as_ref()
            .is_some_and(|t| t.iter().any(|t| !ct.hidden.contains(&t.tree)))
}

/// Whether node `n` is inside the runs of a subtree (`[start, end)` ranges of node numbers).
#[must_use]
pub fn in_runs(runs: &[[u32; 2]], n: u32) -> bool {
    runs.iter().any(|r| r[0] <= n && n < r[1])
}

/// The index of the arrival the layer draws: early or late, rising or falling edge at the pins.
#[must_use]
pub fn arrival_index(mode: Mode, edge: Edge) -> usize {
    let side = if mode == Mode::Early {
        Side::Early
    } else {
        Side::Late
    };
    usize::from(side == Side::Late) * 2 + usize::from(edge == Edge::Fall)
}

/// The end of the scale in ps: the latest sink arrival of the tree for the arrival drawn.
#[must_use]
pub fn scale_max(ct: &ClockTree) -> f64 {
    let side = if ct.mode == Mode::Early {
        Side::Early
    } else {
        Side::Late
    };
    ct.cut
        .as_ref()
        .and_then(|c| c.nodes.first())
        .and_then(|r| r.agg.max.get(side, ct.edge))
        .unwrap_or(1.0)
        .max(1.0)
}

/// The colour of an arrival `v` on the scale that ends at `max`.
#[must_use]
pub fn color_of(stops: &[egui::Color32; 3], v: f32, max: f32) -> egui::Color32 {
    arrival_color(stops, if max > 0.0 { v / max } else { 0.0 })
}

/// The parameters of the frame for the GPU, or none while the layer is off.
#[must_use]
pub fn draw_params(ct: &ClockTree, style: &OverlayStyle, ppp: f32) -> Option<CtreeDraw> {
    if !layer_on(ct) {
        return None;
    }
    let rgba = |c: egui::Color32| {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        [r, g, b, a].map(|v| f32::from(v) / 255.0)
    };
    let selection = ct.sel.map(|sel| {
        let runs = ct
            .sub
            .as_ref()
            .filter(|s| s.0 == sel)
            .map_or_else(|| vec![[sel, sel + 1]], |s| s.1.runs.clone());
        (ct.tree, runs)
    });
    // The trees that are off, ascending (a `BTreeSet` is): any number of them.
    let hidden: Vec<u32> = ct.hidden.iter().copied().collect();
    #[allow(clippy::cast_possible_truncation, reason = "ps at f32 precision")]
    Some(CtreeDraw {
        stops: style.series.arrival.map(rgba),
        max_ps: scale_max(ct) as f32,
        kind: u32::try_from(arrival_index(ct.mode, ct.edge)).unwrap_or(2),
        dim: DIMMED,
        selection,
        hidden,
        sinks: ct.show_sinks,
        line_px: LINE_POINTS * ppp,
        layout_dim: rgba(style.back.gamma_multiply(LAYOUT_DIM)),
    })
}

/// Over the layout: the nodes of the cut with their glyph, the selected one outlined and named,
/// and the root named. The legend of the scale is [`legend`], in the HUD.
pub fn over(painter: &Painter, rect: Rect, c: &Connected, style: OverlayStyle) {
    let ct: &ClockTree = &c.ctree;
    if !layer_on(ct) {
        return;
    }
    let ov = Overlay::new(painter, style);
    let max = scale_max(ct);
    let side = if ct.mode == Mode::Early {
        Side::Early
    } else {
        Side::Late
    };
    if let Some(cut) = &ct.cut {
        let clip = painter.clip_rect();
        let runs: Option<&[[u32; 2]]> = ct
            .sub
            .as_ref()
            .filter(|s| Some(s.0) == ct.sel)
            .map(|s| s.1.runs.as_slice());
        let lit = |node: u32| match (ct.sel, runs) {
            (None, _) => true,
            (Some(_), Some(r)) => in_runs(r, node),
            (Some(s), None) => s == node,
        };
        for n in &cut.nodes {
            let at = crate::netdraw::at(rect, c, n.at);
            if !clip.expand(10.0).contains(at) {
                continue;
            }
            let v = n
                .arrival
                .as_ref()
                .and_then(|a| a.get(side, ct.edge))
                .unwrap_or(0.0);
            #[allow(clippy::cast_possible_truncation, reason = "ps at f32 precision")]
            let color = color_of(&style.series.arrival, v as f32, max as f32);
            let dim = ct.sel.is_some() && !lit(n.node);
            ov.tree_node_styled(
                super::layout::kind_of(&n.role),
                at,
                color,
                false,
                if dim { 0.4 } else { 1.0 },
            );
        }
        if let Some(sel) = ct.selected() {
            let at = crate::netdraw::at(rect, c, sel.at);
            ov.selection(Rect::from_center_size(at, Vec2::splat(20.0)), 0.0);
            let _ = ov.label(
                at + Vec2::new(13.0, -8.0),
                &super::diagram::short_name(sel),
                Some(style.selection),
            );
        }
        if let Some(root) = cut.nodes.first().filter(|r| ct.sel != Some(r.node)) {
            let at = crate::netdraw::at(rect, c, root.at);
            let _ = ov.label(
                at + Vec2::new(12.0, -8.0),
                &super::diagram::short_name(root),
                Some(style.text),
            );
        }
    }
}

/// The legend of the arrival scale of the layer, at its place in the HUD.
pub fn legend(
    painter: &Painter,
    flow: &mut crate::kit::hud::Flow,
    c: &Connected,
    style: OverlayStyle,
) {
    let ct: &ClockTree = &c.ctree;
    if !layer_on(ct) {
        return;
    }
    let max = scale_max(ct);
    let tok = crate::kit::tokens(painter.ctx());
    let _ = crate::kit::hud::scale_legend(
        painter,
        flow,
        "arrival",
        "0.0",
        &crate::kit::axis::ns(max),
        "ns",
        &style.series.arrival,
        tok.text,
        tok.text_dim,
        style.back,
        None,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model() -> ClockTree {
        let mut ct = ClockTree::new("c");
        ct.sync_build(Some(3));
        ct.trees = Some(
            serde_json::from_value::<super::super::wire::Report>(json!({"trees": [
                {"tree": 0, "root": "a", "clocks": [], "levels": 1, "sinks": 1, "gates": 0, "buffers": 0, "inverters": 0},
                {"tree": 1, "root": "b", "clocks": [], "levels": 1, "sinks": 1, "gates": 0, "buffers": 0, "inverters": 0}]}))
            .unwrap()
            .trees,
        );
        ct
    }

    #[test]
    fn the_runs_say_which_nodes_are_in_the_subtree() {
        let runs = [[5, 6], [11, 14], [30, 31]];
        assert!(in_runs(&runs, 5) && in_runs(&runs, 13) && in_runs(&runs, 30));
        assert!(
            !in_runs(&runs, 4) && !in_runs(&runs, 6) && !in_runs(&runs, 14) && !in_runs(&runs, 31)
        );
        assert!(!in_runs(&[], 0));
    }

    #[test]
    fn the_layer_draws_the_arrival_of_the_mode_and_the_edge_on_the_scale_of_the_tree() {
        assert_eq!(arrival_index(Mode::Early, Edge::Rise), 0);
        assert_eq!(arrival_index(Mode::Early, Edge::Fall), 1);
        assert_eq!(arrival_index(Mode::Late, Edge::Rise), 2);
        assert_eq!(arrival_index(Mode::Both, Edge::Fall), 3);
        let stops = crate::view_style::overlay_tokens(true).arrival;
        assert_eq!(color_of(&stops, 0.0, 934.0), stops[0]);
        assert_eq!(color_of(&stops, 934.0, 934.0), stops[2]);
        assert_eq!(color_of(&stops, 467.0, 934.0), stops[1]);
        assert_eq!(color_of(&stops, 5.0, 0.0), stops[0]);
    }

    #[test]
    fn the_frame_parameters_follow_the_model_and_a_switch_is_not_an_upload() {
        let style = crate::view_style::overlay_style(&egui::Context::default());
        let mut ct = model();
        // Everything off but nothing hidden at first: the layer is on once the trees are known.
        assert!(draw_params(&ct, &style, 1.0).is_some());
        assert!(
            draw_params(&ClockTree::new("c"), &style, 1.0).is_none(),
            "no build, no layer"
        );
        let a = draw_params(&ct, &style, 1.0).unwrap();
        assert_eq!(
            (a.kind, a.hidden, a.sinks, a.selection.clone()),
            (2, Vec::new(), true, None)
        );
        // The mode, the edge, the sinks and the trees are fields of the frame.
        ct.mode = Mode::Early;
        ct.edge = Edge::Fall;
        ct.show_sinks = false;
        ct.hidden.insert(1);
        let b = draw_params(&ct, &style, 1.0).unwrap();
        assert_eq!((b.kind, b.hidden.clone(), b.sinks), (1, vec![1], false));
        // All trees off: no layer.
        ct.hidden.insert(0);
        assert!(draw_params(&ct, &style, 1.0).is_none());
        ct.hidden.clear();
        // The hidden trees are whole numbers: a root far up the record (the record numbers trees
        // bottom-up) is not clamped, and root 300 is not root 31.
        ct.hidden.extend([31, 300]);
        assert_eq!(draw_params(&ct, &style, 1.0).unwrap().hidden, vec![31, 300]);
        ct.hidden.clear();
        // A selection is its tree and the runs of its subtree; until the subtree arrives, itself.
        ct.sel = Some(7);
        assert_eq!(
            draw_params(&ct, &style, 1.0).unwrap().selection,
            Some((0, vec![[7, 8]]))
        );
        ct.sub = Some((7, serde_json::from_value(json!({"tree": 0, "root": "a", "clocks": [], "levels": 1, "sinks": 1, "gates": 0, "buffers": 0, "inverters": 0, "runs": [[7, 8], [20, 25]]})).unwrap()));
        assert_eq!(
            draw_params(&ct, &style, 1.0).unwrap().selection,
            Some((0, vec![[7, 8], [20, 25]]))
        );
        // The scale ends at the latest sink of the tree, at least one ps.
        assert!((scale_max(&ct) - 1.0).abs() < f64::EPSILON);
    }
}
