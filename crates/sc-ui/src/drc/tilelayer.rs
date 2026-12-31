//! The rule check layer on the canvas. Its tiles are the groups `drc-<scope>-<build>` (markers)
//! and `drcbin-<scope>-<build>` (bins with counts per rule kind) of the tile route, and they go
//! through the pipeline of the layout tiles: `tiles::Core` fetches, caches and plans them, and the
//! GPU draws them as instances (`tiles/gpu.rs`, `vs_drc`): a marker at least [`MARKER_MIN`]
//! points across in the hue of its rule, a bin in the alert hue by its count. The rule kinds that
//! are off and the largest bin are uniforms of a frame, never a new upload.
//!
//! Below [`RASTER_BELOW_PX_PER_UM`] points per µm the bins are drawn instead of the markers, so
//! the viewer never fetches every marker of a design. The largest bin of the legend is the
//! largest count of every bin tile of the level drawn that arrived (`tiles::Core::bin_max`, kept
//! while the bin group keeps its name), so the colours hold while the view pans within a level.
//!
//! This file has what the canvas needs around it: the parameters of a frame, the picked marker
//! outlined and named, the HUD with the markers in view, the legend and the card of a bin.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "screen points and DBU for display; c the connection, d the model, p a point"
)]

use egui::{Pos2, Rect, Ui};

use crate::kit::overlay::{MARKER_MIN, Overlay};
use crate::model::Connected;
use crate::tiles::gpu::DrcDraw;
use crate::view_style::OverlayStyle;

use super::Drc;
use super::view::{dbu_of, rule_color, um};

/// Below this many points per µm the layer is the density raster of bins.
pub const RASTER_BELOW_PX_PER_UM: f64 = 2.0;
/// The width of the outline and the cross of a marker in points.
pub const LINE_POINTS: f32 = 1.4;

/// Whether the layer is drawn: a check is ready and the layer is on.
#[must_use]
pub fn layer_on(d: &Drc) -> bool {
    d.layer_on && d.build().is_some()
}

/// The least zoom of "Zoom to marker", in points per µm: a quarter above the switch to the bins,
/// so the markers are drawn and not the bins.
pub const MARKER_ZOOM_PX_PER_UM: f64 = RASTER_BELOW_PX_PER_UM * 1.25;

/// The camera of "Zoom to marker" for the marker `r` (DBU) in a canvas of `canvas_px` points at
/// `dbu` per µm: centred on the marker, the marker with a margin of its larger side (at least
/// 2 µm) on every side filling the view, and never below [`MARKER_ZOOM_PX_PER_UM`], so a long
/// marker is centred at the zoom of the markers rather than framed whole in the bins.
#[must_use]
#[allow(clippy::cast_possible_truncation, reason = "2 µm in DBU")]
pub fn camera_for_marker(r: [i32; 4], canvas_px: [f32; 2], dbu: f64) -> crate::tiles::Camera {
    let pad = (r[2] - r[0]).max(r[3] - r[1]).max((2.0 * dbu) as i32);
    let framed = [r[0] - pad, r[1] - pad, r[2] + pad, r[3] + pad];
    let mut cam = crate::ctree::view::camera_for(framed, canvas_px);
    cam.scale = cam.scale.max(MARKER_ZOOM_PX_PER_UM / dbu.max(1e-9));
    cam
}

/// Whether the canvas at `points_per_dbu` with `dbu` per µm shows the bins.
#[must_use]
pub fn bins_shown(points_per_dbu: f64, dbu: f64) -> bool {
    points_per_dbu * dbu < RASTER_BELOW_PX_PER_UM
}

/// The names of the two groups of the check on screen: markers and bins.
#[must_use]
pub fn group_names(d: &Drc) -> Option<(String, String)> {
    let b = d.build()?;
    let s = d.scope.name();
    Some((format!("drc-{s}-{b}"), format!("drcbin-{s}-{b}")))
}

/// The largest bin of the bin tiles of level `z` that arrived, in view or not.
#[must_use]
pub fn max_bin(c: &Connected, z: u8) -> u64 {
    c.core.bin_max(crate::tiles::DRC_BIN_GROUP, z).unwrap_or(1)
}

/// The parameters of the frame for the GPU, or none while the layer is off.
#[must_use]
pub fn draw_params(d: &Drc, style: &OverlayStyle, ppp: f32, max_bin: u64) -> Option<DrcDraw> {
    if !layer_on(d) {
        return None;
    }
    let rgba = |c: egui::Color32| {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        [r, g, b, a].map(|v| f32::from(v) / 255.0)
    };
    let mut hidden = 0u32;
    for (i, r) in sc_tiles::drc::RULES.iter().enumerate() {
        if d.hidden.contains(*r) {
            hidden |= 1 << i;
        }
    }
    Some(DrcDraw {
        colors: sc_tiles::drc::RULES
            .iter()
            .map(|r| rgba(rule_color(style, r)))
            .collect(),
        hidden,
        alert: rgba(style.alert),
        max_bin: max_bin as f32,
        min_px: MARKER_MIN * ppp,
        line_px: LINE_POINTS * ppp,
        layout_dim: [0.0; 4],
        warm: [0.0; 4],
        scale: crate::tiles::gpu::BinScale::Alert,
    })
}

/// The short name of the rule kind `k` of a tile; the last one for a number the list does not have.
fn rule_name(k: u8) -> &'static str {
    let rules = &sc_tiles::drc::RULES;
    rules[usize::from(k).min(rules.len() - 1)]
}

/// The marker of the loaded marker tiles under `p` (a box at least [`MARKER_MIN`] points across),
/// the smallest when several are.
#[must_use]
pub fn marker_at(
    c: &mut Connected,
    rect: Rect,
    p: Pos2,
    draws: &[crate::tiles::Draw],
) -> Option<(u32, sc_tiles::drc::Marker)> {
    let proj = c.proj.clone();
    let mut best: Option<(f32, u32, sc_tiles::drc::Marker)> = None;
    for dr in draws.iter().filter(|x| x.group == crate::tiles::DRC_GROUP) {
        let Some(l) = c.core.loaded(dr.group, dr.source) else {
            continue;
        };
        let Some(t) = &l.drc else { continue };
        for m in &t.markers {
            // A rule that is off is not drawn; one that is not selectable is drawn and ignored.
            if !proj.marker_pickable(rule_name(m.rule)) {
                continue;
            }
            let Some(b) = crate::canvas::rect_of(rect, &c.cam, m.rect) else {
                continue;
            };
            let b = crate::kit::overlay::marker_rect(b);
            if b.contains(p) {
                let area = b.area();
                if best.as_ref().is_none_or(|x| area < x.0) {
                    best = Some((area, m.id, *m));
                }
            }
        }
    }
    best.map(|b| (b.1, b.2))
}

/// The bin of the loaded bin tiles under `p`: its box in DBU and its counts.
#[must_use]
pub fn bin_at(
    c: &mut Connected,
    w: [f64; 2],
    draws: &[crate::tiles::Draw],
) -> Option<([i32; 4], sc_tiles::drc::Bin)> {
    for dr in draws
        .iter()
        .filter(|x| x.group == crate::tiles::DRC_BIN_GROUP)
    {
        let Some(l) = c.core.loaded(dr.group, dr.source) else {
            continue;
        };
        let Some(t) = &l.drc else { continue };
        let s = f64::from(t.bin.max(1));
        let at = [(w[0] / s).floor() as i32, (w[1] / s).floor() as i32];
        if let Some(b) = t.bins.iter().find(|b| b.at == at) {
            let e = i64::from(t.bin);
            let r = [
                i64::from(at[0]) * e,
                i64::from(at[1]) * e,
                i64::from(at[0] + 1) * e,
                i64::from(at[1] + 1) * e,
            ]
            .map(|v| i32::try_from(v).unwrap_or(i32::MAX));
            return Some((r, b.clone()));
        }
    }
    None
}

/// The text of the card of a bin: `x 1 240–1 280, y 880–920 µm`, and `31 markers, 22
/// MetalSpacing, 6 EolSpacing, 3 Short` (rule kinds by count, the most first).
#[must_use]
pub fn bin_text(d: &Drc, r: [i32; 4], b: &sc_tiles::drc::Bin, dbu: f64) -> (String, String) {
    let whole = |v: i32| um(i64::from(v), dbu).trim_end_matches(".000").to_owned();
    let place = format!(
        "x {}–{}, y {}–{} µm",
        whole(r[0]),
        whole(r[2]),
        whole(r[1]),
        whole(r[3])
    );
    let mut counts = b.counts.clone();
    counts.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
    let title = |k: u8| {
        let name = rule_name(k);
        d.check
            .as_ref()
            .and_then(|c| c.1.rules.iter().find(|r| r.rule == name))
            .map_or_else(|| name.to_owned(), |r| r.title.clone())
    };
    let mut parts = vec![format!("{} markers", crate::kit::axis::group(b.total()))];
    parts.extend(counts.iter().map(|(k, n)| format!("{n} {}", title(*k))));
    (place, parts.join(", "))
}

/// Where the label of a marker box `m` goes in `area`: right of the box, or left of it when it
/// would run past the right edge, and never above the top.
#[must_use]
pub fn label_at(m: Rect, width: f32, area: Rect) -> Pos2 {
    let x = if m.right() + 8.0 + width <= area.right() {
        m.right() + 8.0
    } else {
        (m.left() - 8.0 - width).max(area.left())
    };
    Pos2::new(x, (m.top() - 4.0).max(area.top()))
}

/// Over the layout: the picked marker outlined in the selection style and named with its rule,
/// layer and values, and the bin of the card outlined the same way.
pub fn over(painter: &egui::Painter, rect: Rect, c: &Connected, style: OverlayStyle) {
    let d = &c.drc;
    if !layer_on(d) {
        return;
    }
    let ov = Overlay::new(painter, style);
    // The outline of the bin of the card is cut to the die, as its cell is.
    let die = c.die().map(|v| v.round() as i64);
    if bins_shown(c.cam.scale, dbu_of(c))
        && let Some((r, _)) = &d.card
        && let Some(cut) = crate::tiles::gpu::cut_to_die(r.map(i64::from), Some(die))
        && let Some(b) = crate::canvas::rect_of(
            rect,
            &c.cam,
            cut.map(|v| i32::try_from(v).unwrap_or(i32::MAX)),
        )
    {
        ov.selection(b, 0.0);
    }
    let Some(p) = &d.pick else { return };
    let r = p
        .marker
        .as_ref()
        .map(|m| m.rect)
        .or_else(|| p.row.as_ref().map(|x| x.rect));
    let Some(b) = r.and_then(|r| crate::canvas::rect_of(rect, &c.cam, r)) else {
        return;
    };
    let m = crate::kit::overlay::marker_rect(b);
    ov.selection(m, 4.0);
    let color = p.marker.as_ref().map(|x| rule_color(&style, &x.rule));
    if let Some(text) = d.label(dbu_of(c)) {
        let w = painter
            .layout_no_wrap(text.clone(), crate::kit::mono(10.0), style.text)
            .size()
            .x
            + 8.0;
        let _ = ov.label(label_at(m, w, rect), &text, color);
    }
}

/// The HUD of the layer: the scale bar; at fine zoom the markers in view with Previous and
/// Next; at far zoom the legend of the bins and the card of the bin under the pointer with its
/// filter button. The card stays while the pointer is on it, so its button can be reached. `z`
/// is the level drawn; the scale bar and the legend take their places in `flow`.
pub fn hud(
    ui: &mut Ui,
    rect: Rect,
    flow: &mut crate::kit::hud::Flow,
    c: &mut Connected,
    style: OverlayStyle,
    z: u8,
) {
    if !layer_on(&c.drc) {
        return;
    }
    let tok = crate::kit::tokens(ui.ctx());
    let dbu = dbu_of(c);
    let _ = crate::kit::hud::scale_bar(
        ui.painter(),
        flow,
        c.cam.scale * dbu,
        90.0,
        tok.text,
        style.back,
    );
    if bins_shown(c.cam.scale, dbu) {
        hud_bins(ui, rect, flow, c, style, z);
    } else {
        c.drc.card = None;
        hud_in_view(ui, rect, c, style);
    }
}

/// The legend of the bins and the card of the bin of `Drc::card`.
fn hud_bins(
    ui: &mut Ui,
    rect: Rect,
    flow: &mut crate::kit::hud::Flow,
    c: &mut Connected,
    style: OverlayStyle,
    z: u8,
) {
    let tok = crate::kit::tokens(ui.ctx());
    let dbu = dbu_of(c);
    let max = max_bin(c, z);
    crate::kit::overlay::heat::legend(
        ui,
        ui.painter(),
        flow,
        "Markers per bin",
        ("1", &crate::kit::axis::group(max)),
        crate::kit::overlay::heat::hue(&style, None),
        style.back,
    );
    let Some((r, b)) = c.drc.card.clone() else {
        c.drc.card_hovered = false;
        return;
    };
    let (place, counts) = bin_text(&c.drc, r, &b, dbu);
    let at = crate::canvas::rect_of(rect, &c.cam, r)
        .map_or(rect.center(), |x| Pos2::new(x.right() + 2.0, x.top()));
    let mut filter = false;
    let resp = crate::kit::hud::plate(ui.ctx(), "drc-bin-card", at, style.back, |ui| {
        ui.set_max_width(260.0);
        ui.label(
            egui::RichText::new(&place)
                .font(crate::kit::mono(11.0))
                .color(tok.text_strong),
        );
        ui.label(egui::RichText::new(&counts).size(11.5).color(tok.text));
        filter = crate::kit::controls::button(ui, None, "Filter list to this bin", true).clicked();
    });
    c.drc.card_hovered = resp.response.contains_pointer();
    if filter {
        c.drc.filter_within(Some(r));
        c.drc.want_raise();
    }
}

/// The markers in view and the steps through them, at the top right.
fn hud_in_view(ui: &mut Ui, rect: Rect, c: &mut Connected, style: OverlayStyle) {
    let tok = crate::kit::tokens(ui.ctx());
    let n = c.drc.in_view_count();
    let at = Pos2::new(rect.right() - 250.0, rect.top() + 10.0);
    let _ = crate::kit::hud::plate(ui.ctx(), "drc-in-view", at, style.back, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(
                egui::RichText::new("Markers in view")
                    .size(11.5)
                    .color(tok.text_dim),
            );
            ui.label(
                egui::RichText::new(n.map_or_else(|| "…".to_owned(), crate::kit::axis::group))
                    .font(crate::kit::mono(11.0))
                    .color(tok.text_strong),
            );
            let some = n.is_some_and(|n| n > 0);
            if crate::kit::controls::button(ui, None, "Previous", some).clicked() {
                c.drc.step(-1);
            }
            if crate::kit::controls::button(ui, None, "Next", some).clicked() {
                c.drc.step(1);
            }
        });
    });
}

/// The card of a bin follows the pointer: the bin under it, kept while the pointer is on the
/// card, dropped otherwise.
pub fn follow_card(d: &mut Drc, hover: Option<([i32; 4], sc_tiles::drc::Bin)>) {
    match hover {
        Some(h) => d.card = Some(h),
        None if !d.card_hovered => d.card = None,
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drc::wire::{CheckOut, RuleCount};

    #[test]
    fn the_card_of_a_bin_stays_while_the_pointer_is_on_it() {
        let mut d = Drc::new("c");
        let bin = sc_tiles::drc::Bin {
            at: [1, 2],
            counts: vec![(0, 3)],
        };
        follow_card(&mut d, Some(([40, 80, 80, 120], bin.clone())));
        assert!(d.card.is_some());
        // The pointer left the bin for the card: the card stays.
        d.card_hovered = true;
        follow_card(&mut d, None);
        assert!(d.card.is_some());
        // The pointer left both: the card goes.
        d.card_hovered = false;
        follow_card(&mut d, None);
        assert_eq!(d.card, None);
    }

    #[test]
    fn the_bins_are_drawn_below_two_points_per_um() {
        assert!(bins_shown(0.0019, 1000.0));
        assert!(!bins_shown(0.002, 1000.0));
        assert!(!bins_shown(1.0, 1000.0));
    }

    #[test]
    fn the_card_of_a_bin_says_its_place_and_its_rules_by_count() {
        let mut d = Drc::new("c");
        d.check = Some((
            1,
            CheckOut {
                violations: 31,
                rules: vec![
                    RuleCount {
                        code: "DRC0004".into(),
                        rule: "metal_spacing".into(),
                        title: "MetalSpacing".into(),
                        count: 22,
                    },
                    RuleCount {
                        code: "DRC0005".into(),
                        rule: "eol_spacing".into(),
                        title: "EolSpacing".into(),
                        count: 6,
                    },
                    RuleCount {
                        code: "DRC0001".into(),
                        rule: "short".into(),
                        title: "Short".into(),
                        count: 3,
                    },
                ],
                layers: Vec::new(),
            },
        ));
        let b = sc_tiles::drc::Bin {
            at: [31, 22],
            counts: vec![(0, 3), (3, 22), (4, 6)],
        };
        let (place, counts) = bin_text(&d, [1_240_000, 880_000, 1_280_000, 920_000], &b, 1000.0);
        assert_eq!(place, "x 1\u{202F}240–1\u{202F}280, y 880–920 µm");
        assert_eq!(counts, "31 markers, 22 MetalSpacing, 6 EolSpacing, 3 Short");
    }

    #[test]
    fn every_rule_kind_of_a_tile_has_its_own_name() {
        for (k, name) in (0u8..).zip(sc_tiles::drc::RULES) {
            assert_eq!(rule_name(k), name);
        }
        assert_eq!(Some(&rule_name(u8::MAX)), sc_tiles::drc::RULES.last());
    }

    #[test]
    fn the_frame_parameters_follow_the_model() {
        let style = crate::view_style::overlay_style(&egui::Context::default());
        let mut d = Drc::new("c");
        assert!(
            draw_params(&d, &style, 2.0, 38).is_none(),
            "no check, no layer"
        );
        d.scope = crate::drc::wire::Scope::All;
        d.states[2] = Some((
            crate::timing::wire::StateWire {
                state: "ready".into(),
                build: Some(4),
                ..Default::default()
            },
            0.0,
        ));
        let p = draw_params(&d, &style, 2.0, 38).unwrap();
        assert_eq!(p.colors.len(), sc_tiles::drc::RULES.len());
        assert_eq!((p.hidden, p.max_bin), (0, 38.0));
        assert!(
            (p.min_px - 20.0).abs() < f32::EPSILON,
            "10 points at 2 pixels a point"
        );
        d.hidden.insert("metal_spacing".into());
        d.hidden.insert("short".into());
        assert_eq!(draw_params(&d, &style, 2.0, 1).unwrap().hidden, 0b1001);
        assert_eq!(
            group_names(&d),
            Some(("drc-all-4".to_owned(), "drcbin-all-4".to_owned()))
        );
        d.layer_on = false;
        assert!(draw_params(&d, &style, 2.0, 1).is_none());
    }

    /// "Zoom to marker" centres the marker and draws the markers, for a small marker, a long one
    /// (a short along a rail of a row) and a design of another DBU.
    #[test]
    fn zoom_to_a_marker_centres_it_at_the_zoom_of_the_markers() {
        for (r, dbu) in [
            ([5_679, 16_080, 5_819, 16_220], 1000.0),
            ([5_679, 16_080, 705_679, 16_420], 1000.0),
            ([200, 400, 220, 420], 2000.0),
        ] {
            let cam = camera_for_marker(r, [900.0, 450.0], dbu);
            let centre = [
                f64::midpoint(f64::from(r[0]), f64::from(r[2])),
                f64::midpoint(f64::from(r[1]), f64::from(r[3])),
            ];
            assert_eq!(cam.center, centre, "{r:?}");
            assert!(
                cam.scale * dbu >= RASTER_BELOW_PX_PER_UM && !bins_shown(cam.scale, dbu),
                "{r:?} at {} points per µm shows the bins",
                cam.scale * dbu
            );
        }
        // A small marker is framed with room around it: it fills less than the view.
        let cam = camera_for_marker([5_679, 16_080, 5_819, 16_220], [900.0, 450.0], 1000.0);
        assert!(140.0 * cam.scale < 450.0 * 0.5);
    }
}
