//! The panel contents: the canvas, the layers, the hierarchy and search, the properties, the
//! console, the history, the diagnostics and the metrics of the open design.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "sizes for display only"
)]

use sc_craft_adapter::docking::{Panel, PanelContent};
use sc_render::{ObjectRole, style_for};

use crate::canvas;
use crate::client::Entry;
use crate::kit::{self, analysis::AnalysisState};
use crate::model::{Connected, LAYER_NAMES, Model};
use crate::session::Link;

pub struct Panels<'a> {
    pub model: &'a mut Model,
    pub diagnostics: &'a [String],
}

/// The panel header of the kit: title, state chip and info lines.
fn header(ui: &mut egui::Ui, title: &str, state: Option<&AnalysisState>, info: &[String]) {
    kit::chip::panel_header(ui, title, state, info, |_| {});
}

/// `1 message`, `2 messages`.
fn count_text(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn singleline(text: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text).align(egui::Align2::LEFT_CENTER)
}

impl PanelContent<Panel> for Panels<'_> {
    fn logical_label(&self, panel: &Panel) -> String {
        if *panel != Panel::Canvas {
            return panel.label().into();
        }
        match (&self.model.conn, &self.model.opening) {
            (Some(c), _) => c.session.label().to_owned(),
            (None, Some(o)) => format!("Opening {}", o.label),
            (None, None) => "Not connected".into(),
        }
    }

    fn body(&mut self, ui: &mut egui::Ui, panel: &Panel) {
        let Some(c) = self.model.conn.as_mut() else {
            if *panel == Panel::Canvas {
                not_connected(ui, self.model);
            } else if *panel == Panel::Diagnostics {
                header(
                    ui,
                    "Diagnostics",
                    None,
                    &[count_text(self.diagnostics.len(), "message")],
                );
                for d in self.diagnostics {
                    ui.label(d);
                }
                if self.diagnostics.is_empty() {
                    ui.weak("Not connected.");
                }
            } else {
                ui.weak("Not connected. Open a checkpoint or a server from the File menu.");
            }
            return;
        };
        match panel {
            Panel::Canvas => {
                let fit = std::mem::take(&mut self.model.fit_pending);
                let out = canvas::show(ui, c, self.model.tool, fit, &mut self.model.view_rulers);
                self.model.pointer = out.pointer;
                if let Some(tool) = out.set_tool {
                    self.model.tool = tool;
                }
                self.model.last_canvas = Some(ui.min_rect());
                c.canvas_px = [ui.min_rect().width(), ui.min_rect().height()];
            }
            Panel::Layers => layers(ui, c),
            Panel::Hierarchy => hierarchy(ui, c),
            Panel::Properties => properties(ui, c),
            Panel::Console => console(ui, c),
            Panel::History => history(ui, c),
            Panel::Diagnostics => diagnostics(ui, c, self.diagnostics),
            Panel::Metrics => metrics(ui, c),
            Panel::TimingPaths => crate::timing::view::paths_panel(ui, c),
            Panel::PathInspector => crate::timing::view::inspector_panel(ui, c),
            Panel::SlackHistogram => crate::timing::view::histogram_panel(ui, c),
            Panel::ClockTree => crate::ctree::view::panel(ui, c),
            Panel::Drc => crate::drc::view::panel(ui, c),
        }
    }
}

fn not_connected(ui: &mut egui::Ui, model: &mut Model) {
    let rect = ui.available_rect_before_wrap();
    ui.painter()
        .rect_filled(rect, 0.0, crate::view_style::backdrop_color(ui.ctx()));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink(24.0))
            .layout(egui::Layout::top_down(egui::Align::Center)),
    );
    child.add_space(rect.height() * 0.3);
    if let Some(o) = &model.opening {
        child.label(egui::RichText::new(format!("Opening {}...", o.label)).size(15.0));
        child.weak("Loading a large checkpoint takes a while.");
        if child.button("Cancel").clicked() {
            o.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    } else {
        child.label(
            egui::RichText::new("Not connected")
                .size(15.0)
                .color(crate::view_style::quiet_color(child.ctx())),
        );
        if let Some(e) = &model.open_error {
            child.colored_label(crate::view_style::alert_color(child.ctx()), e);
        }
        if child.button("Open...").clicked() {
            model.dialog = true;
        }
    }
    ui.allocate_rect(rect, egui::Sense::hover());
}

fn swatch(ui: &mut egui::Ui, color: egui::Color32, outline: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, 9.0), egui::Sense::hover());
    if outline {
        ui.painter().rect_stroke(
            rect,
            0.0,
            egui::Stroke::new(1.0, color),
            egui::StrokeKind::Inside,
        );
    } else {
        ui.painter().rect_filled(rect, 0.0, color);
    }
}

/// The swatch of a macro: the canvas colour with dense dots in the macro colour and an outline.
fn dotted_swatch(ui: &mut egui::Ui, color: egui::Color32, back: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, 9.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, back);
    for (x, y) in [(2.0, 2.0), (6.0, 2.0), (2.0, 6.0), (6.0, 6.0), (4.0, 4.0)] {
        p.circle_filled(rect.min + egui::vec2(x, y), 0.8, color);
    }
    p.rect_stroke(
        rect,
        0.0,
        egui::Stroke::new(1.0, color),
        egui::StrokeKind::Inside,
    );
}

fn layers(ui: &mut egui::Ui, c: &mut Connected) {
    let st = style_for(ui.ctx());
    let colors = [
        (st.object(ObjectRole::Row).stroke.color, true),
        (st.object(ObjectRole::Bound).stroke.color, false),
        (st.object(ObjectRole::Block).stroke.color, false),
        (st.object(ObjectRole::Cell).stroke.color, true),
        (st.object(ObjectRole::Macro).stroke.color, false),
        (st.object(ObjectRole::Timing).stroke.color, false),
    ];
    header(
        ui,
        "Layers",
        None,
        &[count_text(c.catalog.len(), "technology layer")],
    );
    crate::view_style::scheme_selector(ui);
    ui.horizontal(|ui| {
        if ui.small_button("Show all").clicked() {
            c.mask = [true; crate::tiles::gpu::SLOTS];
        }
        if ui.small_button("Hide all").clicked() {
            c.mask = [false; crate::tiles::gpu::SLOTS];
        }
    });
    ui.spacing_mut().item_spacing.y = 0.0;
    for (i, name) in LAYER_NAMES.iter().enumerate() {
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.checkbox(&mut c.mask[i], "");
                if *name == "Macros" {
                    dotted_swatch(ui, colors[i].0, st.background);
                } else {
                    swatch(ui, colors[i].0, colors[i].1);
                }
                ui.label(*name);
            },
        );
    }
    ui.separator();
    ui.checkbox(&mut c.labels, "Instance names at the finest level");
    ui.checkbox(&mut c.macro_labels, "Macro names");
    analysis_overlays(ui, c);
    crate::ctree::view::layer_rows(ui, c);
    crate::drc::view::layer_rows(ui, c);
    technology_layers(ui, c);
}

/// The overlays of the selection, with visibility only: the wiring of the selected net on every
/// layer and the fly-lines.
fn analysis_overlays(ui: &mut egui::Ui, c: &mut Connected) {
    use crate::kit::controls::Swatch;
    let style = crate::view_style::overlay_style(ui.ctx());
    ui.separator();
    ui.strong("Analysis overlays");
    for (on, kind, label) in [
        (
            &mut c.links.show_net,
            Swatch::Outline(style.highlight),
            "Selected net, all layers",
        ),
        (
            &mut c.links.show_fly,
            Swatch::Line(style.highlight),
            "Fly-lines",
        ),
    ] {
        swatch_row(ui, on, &kind, label);
    }
}

/// A row of the Layers panel: a switch, a swatch and a label.
pub(crate) fn swatch_row(
    ui: &mut egui::Ui,
    on: &mut bool,
    kind: &crate::kit::controls::Swatch,
    label: &str,
) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 24.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.checkbox(on, "");
            crate::kit::controls::swatch(ui, kind);
            ui.label(label);
        },
    );
}

/// A number key of a routing layer: the key toggles the layer and the cut layer just above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerKey {
    /// The key: 1 to 9, and 10 for the key `0`.
    pub key: u8,
    /// The routing layer (technology layer index).
    pub routing: u16,
    /// The cut layer directly above it in library order, if there is one.
    pub cut: Option<u16>,
}

/// The number keys of the routing layers: the routing layers in stack order from the bottom, the
/// first ten, are the keys 1 to 9 and 10 (the key `0`). The cut layer of a key is the layer just
/// above its routing layer in library order, when that is a cut. Layer names are not used, so
/// any technology works. Sorted by key.
#[must_use]
pub fn layer_keys(routing: &[bool], cut: &[bool]) -> Vec<LayerKey> {
    routing
        .iter()
        .enumerate()
        .filter(|(_, r)| **r)
        .zip(1u8..=10)
        .filter_map(|((i, _), key)| {
            let above = i + 1;
            Some(LayerKey {
                key,
                routing: u16::try_from(i).ok()?,
                cut: cut
                    .get(above)
                    .copied()
                    .unwrap_or(false)
                    .then(|| u16::try_from(above).ok())
                    .flatten(),
            })
        })
        .collect()
}

/// Presses the key `key` (1 to 10): the layer and its cut take the opposite of the state of the
/// routing layer, so both end on or both end off.
pub fn toggle_key(on: &mut std::collections::BTreeSet<u16>, keys: &[LayerKey], key: u8) {
    let Some(k) = keys.iter().find(|k| k.key == key) else {
        return;
    };
    let turn_on = !on.contains(&k.routing);
    for g in std::iter::once(k.routing).chain(k.cut) {
        if turn_on {
            on.insert(g);
        } else {
            on.remove(&g);
        }
    }
}

/// A technology layer of the panel.
#[derive(Clone, Debug, PartialEq)]
pub struct TechRow {
    /// The number key of the layer, as it is written (`0` for the tenth).
    pub key: Option<u8>,
    /// The group of tiles (the layer index).
    pub group: u16,
    /// The layer name.
    pub name: String,
    /// The outline colour of the layer in the active scheme.
    pub color: egui::Color32,
    /// The pattern of the layer.
    pub pattern: sc_render::FillPattern,
    /// A cut layer is drawn hatched.
    pub cut: bool,
    /// The kinds with content on the layer, in the order of the panel.
    pub kinds: Vec<sc_tiles::Kind>,
}

/// The sub-toggles of a layer, in panel order, with their names.
///
/// A via has no sub-toggle: its cut layer's row switches the cut and both enclosures.
const TECH_KINDS: [(sc_tiles::Kind, &str); 3] = [
    (sc_tiles::Kind::Pins, "pins"),
    (sc_tiles::Kind::Wires, "wires"),
    (sc_tiles::Kind::Obstructions, "obstructions"),
];

/// The technology layers of the archive in library order, one row each, with the kinds that
/// have content on them. A layer that has no tiles (not in `groups`) has no row.
#[must_use]
pub fn tech_rows(meta: &crate::tiles::ClientMeta, style: &sc_render::RenderStyle) -> Vec<TechRow> {
    let mut groups: Vec<u16> = meta
        .groups
        .iter()
        .copied()
        .filter(|g| *g != sc_tiles::PLACEMENT)
        .collect();
    groups.sort_unstable();
    let keys = layer_keys(&meta.tech_routing, &meta.tech_cut);
    groups
        .into_iter()
        .map(|g| TechRow {
            key: keys.iter().find(|k| k.routing == g).map(|k| k.key),
            group: g,
            name: meta
                .tech
                .get(usize::from(g))
                .cloned()
                .unwrap_or_else(|| format!("L{g}")),
            color: style.technology(u32::from(g)).stroke.color,
            pattern: style.technology(u32::from(g)).pattern,
            cut: meta.tech_cut.get(usize::from(g)).copied().unwrap_or(false),
            kinds: TECH_KINDS
                .iter()
                .map(|(k, _)| *k)
                .filter(|k| {
                    meta.tech_kinds.contains(&(g, *k))
                        || (*k == sc_tiles::Kind::Wires
                            && meta.tech_kinds.contains(&(g, sc_tiles::Kind::SpecialWires)))
                })
                .collect(),
        })
        .collect()
}

/// One row per technology layer of the archive, with a switch per kind on it. A layer is
/// fetched only while it is on; the switches of the kinds only change what is drawn and picked.
fn technology_layers(ui: &mut egui::Ui, c: &mut Connected) {
    let rows = tech_rows(c.core.meta(), &style_for(ui.ctx()));
    if rows.is_empty() {
        return;
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Technology layers");
        if ui.small_button("Show all").clicked() {
            c.tech_on.extend(rows.iter().map(|r| r.group));
        }
        if ui.small_button("Hide all").clicked() {
            c.tech_on.clear();
        }
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut c.classes.signal, "Signal")
            .on_hover_text("Regular wiring and its vias, on the layers that are on");
        ui.checkbox(&mut c.classes.power, "Power").on_hover_text(
            "Special wiring (power grid, stripes, rings) and its vias, on the layers that are on",
        );
        ui.checkbox(&mut c.classes.obstructions, "Obstructions")
            .on_hover_text(
                "The obstructions of the cells, on the layers that are on (off by default)",
            );
    });
    for row in rows {
        let mut on = c.tech_on.contains(&row.group);
        ui.horizontal(|ui| {
            if ui.checkbox(&mut on, "").changed() {
                if on {
                    c.tech_on.insert(row.group);
                } else {
                    c.tech_on.remove(&row.group);
                }
            }
            swatch(ui, row.color, row.cut);
            if let Some(k) = row.key {
                ui.weak(if k == 10 { 0 } else { k }.to_string());
            }
            ui.label(if row.cut {
                format!("{} (cut)", row.name)
            } else {
                row.name.clone()
            });
        });
        if on && (!row.cut || !row.kinds.is_empty()) {
            ui.indent(("tech-kinds", row.group), |ui| {
                ui.horizontal_wrapped(|ui| {
                    if !row.cut {
                        let mut dots = c.dense_dots.contains(&row.group);
                        if ui
                            .checkbox(&mut dots, "dots")
                            .on_hover_text("Fill with dense dots")
                            .changed()
                        {
                            if dots {
                                c.dense_dots.insert(row.group);
                            } else {
                                c.dense_dots.remove(&row.group);
                            }
                        }
                    }
                    for (kind, name) in TECH_KINDS {
                        if !row.kinds.contains(&kind) {
                            continue;
                        }
                        let mut shown = !c.tech_off.contains(&(row.group, kind));
                        if ui.checkbox(&mut shown, name).changed() {
                            if shown {
                                c.tech_off.remove(&(row.group, kind));
                            } else {
                                c.tech_off.insert((row.group, kind));
                            }
                        }
                    }
                });
            });
        }
    }
}

/// What follows the name of a result: its kind and its module.
fn entry_suffix(e: &Entry) -> String {
    match &e.module {
        Some(m) => format!("  ({}, in {m})", e.kind),
        None => format!("  ({})", e.kind),
    }
}

fn entry_label(e: &Entry) -> String {
    match &e.module {
        Some(m) => format!("{}  ({}, in {m})", e.name, e.kind),
        None => format!("{}  ({})", e.name, e.kind),
    }
}

fn tree_level(ui: &mut egui::Ui, c: &mut Connected, parent: Option<(String, u32)>, depth: usize) {
    if depth > 24 {
        return;
    }
    let node = c.tree.get(&parent).cloned().unwrap_or_default();
    if !node.loaded && !node.loading {
        c.ask_tree(parent.clone());
    }
    for e in &node.items {
        if e.kind == "instance" && !e.has_children || e.kind == "net" {
            if ui.selectable_label(false, entry_label(e)).clicked() {
                c.select(&e.kind, e.id);
            }
        } else {
            let id = ui.make_persistent_id((e.kind.as_str(), e.id, depth));
            egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                id,
                depth == 0,
            )
            .show_header(ui, |ui| {
                if ui.selectable_label(false, entry_label(e)).clicked() {
                    c.select(&e.kind, e.id);
                }
            })
            .body(|ui| tree_level(ui, c, Some((e.kind.clone(), e.id)), depth + 1));
        }
    }
    if node.loading {
        ui.weak("loading...");
    } else if node.next.is_some() && ui.small_button("more").clicked() {
        c.more_tree(parent);
    }
}

/// How long the text of the search box must be still before the search runs, in seconds.
const SEARCH_DEBOUNCE: f64 = 0.2;

fn hierarchy(ui: &mut egui::Ui, c: &mut Connected) {
    let now = ui.input(|i| i.time);
    ui.horizontal(|ui| {
        let r = ui.add(
            singleline(&mut c.search.text)
                .hint_text("Search instances and nets")
                .desired_width(ui.available_width() - 60.0),
        );
        if r.changed() {
            c.search.edited = Some(now);
        }
        let go = ui.button("Find").clicked()
            || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        if go {
            c.run_search();
        }
    });
    // A search runs once the text has been still for a moment, so typing is not a request per key.
    if let Some(t) = c.search.edited {
        if now - t >= SEARCH_DEBOUNCE {
            c.run_search();
        } else {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(SEARCH_DEBOUNCE));
        }
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if !c.search.asked.is_empty() {
                ui.strong(format!("Results for \"{}\"", c.search.asked));
                if let Some(e) = &c.search.error {
                    ui.colored_label(crate::view_style::alert_color(ui.ctx()), e);
                }
                let items = c.search.items.clone();
                for e in &items {
                    let job = crate::kit::highlight::matched_text(
                        ui,
                        &e.name,
                        &e.positions,
                        &entry_suffix(e),
                    );
                    if ui.selectable_label(false, job).clicked() {
                        if e.kind == "net" {
                            c.show_net(&e.name);
                        } else {
                            c.select(&e.kind, e.id);
                        }
                    }
                }
                if c.search.loading {
                    ui.weak("searching...");
                } else if items.is_empty() {
                    ui.weak("nothing found");
                } else if c.search.cut {
                    ui.weak("The search was cut: a better match may be missing");
                }
                ui.separator();
            }
            tree_level(ui, c, None, 0);
        });
}

/// What the header of the Properties dock says: the last thing selected, a clock tree node, a
/// marker or an object of the canvas.
#[must_use]
pub(crate) fn properties_info(c: &Connected) -> String {
    use crate::model::PropsOwner;
    let node = match c.props_owner() {
        PropsOwner::ClockTree => c
            .ctree
            .selected()
            .map(|n| format!("clock {} {}", n.role, crate::ctree::diagram::short_name(n))),
        PropsOwner::Marker => crate::drc::view::selection_text(&c.drc),
        PropsOwner::Canvas => None,
    };
    match (&node, &c.props, &c.pick) {
        (Some(n), _, _) => n.clone(),
        (None, Some(p), _) => format!("{} #{}", p.kind, p.id),
        (None, None, Some(k)) => format!("{} #{}", k.kind, k.id),
        (None, None, None) => "Nothing selected".to_owned(),
    }
}

fn properties(ui: &mut egui::Ui, c: &mut Connected) {
    let info = properties_info(c);
    header(ui, "Properties", None, &[info]);
    // The last thing selected owns the dock: a clock tree node, a marker, or an object of the
    // canvas.
    match c.props_owner() {
        crate::model::PropsOwner::ClockTree if crate::ctree::view::properties(ui, c) => return,
        crate::model::PropsOwner::Marker if crate::drc::view::properties(ui, c) => return,
        _ => {}
    }
    let Some(p) = c.props.clone() else {
        match &c.pick {
            Some(k) => ui.weak(format!("{} {}: loading...", k.kind, k.id)),
            None => ui.weak("Click an object on the canvas or in the hierarchy."),
        };
        return;
    };
    ui.strong(format!("{} {}", p.kind, p.name));
    // The properties are the key and value table of every panel.
    let mut rows: Vec<(String, String)> = vec![("row".to_owned(), p.id.to_string())];
    if let Some(r) = p.rect {
        rows.push((
            "box (DBU)".to_owned(),
            format!("{} {} {} {}", r[0], r[1], r[2], r[3]),
        ));
    }
    for f in &p.fields {
        rows.push((f.name.clone(), f.value.clone()));
    }
    let refs: Vec<(&str, &str)> = rows.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let _ = crate::kit::table::key_values(ui, "props", &refs, None);
    ui.horizontal(|ui| {
        if let Some(r) = p.rect
            && ui.button("Zoom to").clicked()
        {
            let w = f64::from(r[2] - r[0]).max(1.0);
            let h = f64::from(r[3] - r[1]).max(1.0);
            let target = crate::tiles::Camera {
                center: [
                    f64::midpoint(f64::from(r[0]), f64::from(r[2])),
                    f64::midpoint(f64::from(r[1]), f64::from(r[3])),
                ],
                scale: (c.fit.scale * 0.5).max(300.0 / w.max(h)),
            };
            c.zoom_to(ui.ctx(), target);
        }
        if let Some(net) = p.fields.iter().find(|f| f.name == "net")
            && ui.button("Show net").clicked()
        {
            c.show_net(&net.value);
        }
        if c.highlight.is_some() && ui.button("Clear net").clicked() {
            c.highlight = None;
        }
    });
    connectivity(ui, c);
    if let Some(h) = &c.highlight {
        ui.separator();
        ui.strong(format!("Net {}: {} ends", h.net, h.ends.len()));
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .show(ui, |ui| {
                for e in &h.ends {
                    ui.monospace(e);
                }
            });
    }
}

/// The camera that centres `p` with about 300 points across 2000 DBU.
fn pin_camera(c: &Connected, p: [i32; 2]) -> crate::tiles::Camera {
    crate::tiles::Camera {
        center: [f64::from(p[0]), f64::from(p[1])],
        scale: (c.fit.scale * 0.5).max(300.0 / 2000.0),
    }
}

/// The connectivity of the selection: the driver, fanout, routed length and pins of a net, or
/// the legend of the nets of an instance.
#[allow(
    clippy::too_many_lines,
    reason = "the net summary and the instance legend in order"
)]
fn connectivity(ui: &mut egui::Ui, c: &mut Connected) {
    use crate::netview::driver_and_fanout;
    let tok = crate::kit::tokens(ui.ctx());
    let dbu = c.core.meta().dbu_per_micron;
    let tech = style_for(ui.ctx());
    if let Some(n) = &c.links.net {
        ui.separator();
        ui.strong("Connectivity");
        let mut zoom = None;
        if let Some(pins) = &n.pins {
            let (driver, fanout) = driver_and_fanout(&pins.pins);
            let more = if pins.cut { "+" } else { "" };
            let fan = format!("{fanout}{more}");
            let _ = crate::kit::table::key_values(
                ui,
                "netsum",
                &[
                    ("driver", driver.unwrap_or("none")),
                    ("fanout", fan.as_str()),
                ],
                None,
            );
        } else {
            ui.weak("pins: loading...");
        }
        match &n.stats {
            Some(st) if st.layers.is_empty() => {
                ui.weak(if st.cut {
                    "no wires in the first reply"
                } else {
                    "unrouted"
                });
            }
            Some(st) => {
                let max = st.layers.iter().map(|l| l.length).max().unwrap_or(1);
                let bound = if st.cut { "at least " } else { "" };
                let unit = if dbu.is_some() { "um" } else { "DBU" };
                ui.weak(format!(
                    "routed length per layer ({bound}{unit}), {} vias",
                    st.vias
                ));
                let rows: Vec<crate::kit::bars::BarRow> = st
                    .layers
                    .iter()
                    .map(|l| crate::kit::bars::BarRow {
                        label: l.name.clone(),
                        value: length_text(l.length, dbu),
                        fraction: crate::kit::bars::bar_fraction(l.length, max),
                        color: tech.technology(u32::from(l.layer)).stroke.color,
                        off: !c.tech_on.contains(&l.layer),
                    })
                    .collect();
                crate::kit::bars::bar_list(ui, &rows);
            }
            None => {}
        }
        for text in [c.links.cut_text(), c.links.failure_text()]
            .into_iter()
            .flatten()
        {
            ui.colored_label(tok.text_dim, text);
        }
        if let Some(pins) = &n.pins {
            let list = &pins.pins;
            ui.allocate_ui(egui::vec2(ui.available_width(), 170.0), |ui| {
                let cols = [
                    crate::kit::table::Col::new("Pin", crate::kit::table::Width::Rest),
                    crate::kit::table::Col::new("Dir", crate::kit::table::Width::Fixed(48.0)),
                ];
                let out = crate::kit::table::table(
                    ui,
                    "netpins",
                    &cols,
                    list.len(),
                    None,
                    crate::kit::table::DENSE_ROW_HEIGHT,
                    |row, col, ui| {
                        let p = &list[row];
                        if col == 0 {
                            crate::kit::table::name_cell(ui, &p.label);
                        } else {
                            ui.label(match p.dir {
                                crate::netview::Dir::Driver => "driver",
                                crate::netview::Dir::Load => "load",
                                crate::netview::Dir::Bidir => "both",
                            });
                        }
                    },
                );
                if let Some(i) = out.clicked
                    && let Some(pt) = list[i].point
                {
                    zoom = Some(pt);
                }
            });
        }
        if let Some(pt) = zoom {
            let target = pin_camera(c, pt);
            c.zoom_to(ui.ctx(), target);
        }
    }
    if c.links.inst.is_some() {
        connections_table(ui, c, &tok);
    }
}

/// The text of a length: micrometres when the unit is known, else DBU.
fn length_text(dbu_len: i64, dbu_per_micron: Option<u32>) -> String {
    match dbu_per_micron {
        Some(d) if d > 0 => format!("{:.1}", dbu_len as f64 / f64::from(d)),
        _ => dbu_len.to_string(),
    }
}

/// The camera that fits the box `b` (DBU), with at most 300 points across it.
fn box_camera(c: &Connected, b: [i32; 4]) -> crate::tiles::Camera {
    let w = f64::from(b[2] - b[0]).max(1000.0);
    let h = f64::from(b[3] - b[1]).max(1000.0);
    crate::tiles::Camera {
        center: [
            f64::midpoint(f64::from(b[0]), f64::from(b[2])),
            f64::midpoint(f64::from(b[1]), f64::from(b[3])),
        ],
        scale: (c.fit.scale * 0.5).max(300.0 / w.max(h)),
    }
}

/// The connections of a selected instance: the switch for clock, reset and power nets and a
/// table of its pins (net colour, pin, direction, net, fanout); a click on a row zooms to the net.
fn connections_table(ui: &mut egui::Ui, c: &mut Connected, tok: &sc_craft_adapter::theme::Tokens) {
    use crate::kit::table::{Col, DENSE_ROW_HEIGHT, Width, name_cell, num_cell, table};
    use crate::netview::{Dir, FlyMode, connection_rows};
    ui.separator();
    ui.strong("Connections");
    if c.links.mode == FlyMode::Off {
        ui.weak("Fly-lines are off (toolbar).");
        return;
    }
    let mut show = c.links.show_infra;
    ui.horizontal(|ui| {
        crate::kit::controls::switch(ui, &mut show);
        ui.label("Show clock, reset and power nets");
    });
    c.links.show_infra = show;
    for text in [c.links.cut_text(), c.links.failure_text()]
        .into_iter()
        .flatten()
    {
        ui.colored_label(tok.text_dim, text);
    }
    let Some(conns) = c.links.conns() else {
        ui.weak("loading...");
        return;
    };
    let rows = connection_rows(conns, c.links.show_infra);
    if rows.is_empty() {
        ui.weak("no connected pins");
        return;
    }
    let style = crate::view_style::overlay_style(ui.ctx());
    let cols = [
        Col::new("", Width::Fixed(18.0)),
        Col::new("Pin", Width::Fixed(48.0)),
        Col::new("Dir", Width::Fixed(30.0)),
        Col::new("Net", Width::Rest),
        Col::new("Fanout", Width::Fixed(52.0)).right(),
    ];
    let height = (rows.len() as f32 * DENSE_ROW_HEIGHT + 24.0).min(220.0);
    let mut zoom = None;
    ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
        let out = table(
            ui,
            "instconns",
            &cols,
            rows.len(),
            None,
            DENSE_ROW_HEIGHT,
            |i, col, ui| {
                let r = &rows[i];
                let color =
                    style.series.nets[crate::netview::net_slot(r.net) % style.series.nets.len()];
                match col {
                    0 if !r.hidden => {
                        crate::kit::controls::swatch(
                            ui,
                            &crate::kit::controls::Swatch::Fill(color),
                        );
                    }
                    0 => {}
                    1 => {
                        ui.label(egui::RichText::new(&r.pin).font(crate::kit::mono(11.0)));
                    }
                    2 => {
                        ui.weak(match r.dir {
                            Dir::Driver => "out",
                            Dir::Load => "in",
                            Dir::Bidir => "io",
                        });
                    }
                    3 => {
                        if r.hidden {
                            ui.weak(format!(
                                "{} ({}, hidden)",
                                r.net_name,
                                r.class.map_or("", |k| k.name())
                            ));
                        } else {
                            name_cell(ui, &r.net_name);
                        }
                    }
                    _ => num_cell(ui, &r.fanout.to_string()),
                }
            },
        );
        if let Some(i) = out.clicked {
            zoom = rows[i].bbox;
        }
    });
    if let Some(b) = zoom {
        let target = box_camera(c, b);
        c.zoom_to(ui.ctx(), target);
    }
}

fn console(ui: &mut egui::Ui, c: &mut Connected) {
    let shared = c.session.shared();
    let live = shared.status.as_ref().is_some_and(|s| s.mode == "live");
    if !live {
        ui.weak("This server is read-only: start it with --live to run commands.");
    }
    egui::ScrollArea::vertical()
        .stick_to_bottom(true)
        .max_height((ui.available_height() - 34.0).max(40.0))
        .show(ui, |ui| {
            for line in &c.output {
                ui.monospace(line);
            }
        });
    ui.horizontal(|ui| {
        let r = ui.add_enabled(
            live,
            singleline(&mut c.console)
                .hint_text("command-id {\"param\": 1}, undo, redo, cancel")
                .desired_width(ui.available_width() - 110.0),
        );
        let run = ui.add_enabled(live, egui::Button::new("Run")).clicked()
            || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        if run {
            c.run_console();
            r.request_focus();
        }
        if ui.add_enabled(live, egui::Button::new("Undo")).clicked() {
            c.console = "undo".into();
            c.run_console();
        }
    });
}

fn history(ui: &mut egui::Ui, c: &mut Connected) {
    let shared = c.session.shared();
    ui.horizontal(|ui| {
        let live = shared.status.as_ref().is_some_and(|s| s.mode == "live");
        if ui.add_enabled(live, egui::Button::new("Undo")).clicked() {
            c.console = "undo".into();
            c.run_console();
        }
        if ui.add_enabled(live, egui::Button::new("Redo")).clicked() {
            c.console = "redo".into();
            c.run_console();
        }
        ui.weak(format!(
            "keeps {} commands",
            shared.history.max_accepted_commands
        ));
    });
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for r in shared.history.records.iter().rev() {
                ui.label(format!(
                    "{}  {}  [{}, {}]",
                    r.sequence,
                    r.command.as_deref().unwrap_or("?"),
                    r.disposition,
                    r.action
                ));
            }
            if shared.history.records.is_empty() {
                ui.weak("No accepted commands yet.");
            }
        });
}

fn diagnostics(ui: &mut egui::Ui, c: &Connected, own: &[String]) {
    let shared = c.session.shared();
    let total = own.len() + c.table_notes.len() + c.errors.len() + shared.observations.len();
    header(ui, "Diagnostics", None, &[count_text(total, "message")]);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Link::Down(why) = &shared.link {
                ui.colored_label(
                    crate::view_style::alert_color(ui.ctx()),
                    format!("Disconnected: {why}"),
                );
            }
            if let Some(st) = &shared.status {
                if let Some(e) = &st.build_error {
                    ui.colored_label(
                        crate::view_style::alert_color(ui.ctx()),
                        format!(
                            "Pyramid build failed: {}",
                            e["message"].as_str().unwrap_or("")
                        ),
                    );
                }
                if let Some(f) = &st.failed {
                    ui.colored_label(
                        crate::view_style::alert_color(ui.ctx()),
                        format!("The session stopped: {f}"),
                    );
                }
            }
            for d in own
                .iter()
                .chain(c.table_notes.iter())
                .chain(c.errors.iter())
            {
                ui.label(d);
            }
            if shared.observations.is_empty()
                && own.is_empty()
                && c.table_notes.is_empty()
                && c.errors.is_empty()
            {
                ui.weak("No events yet.");
            }
            for (n, line) in shared.observations.iter().rev().take(500) {
                ui.monospace(format!("{n:>6}  {line}"));
            }
        });
}

fn metrics(ui: &mut egui::Ui, c: &Connected) {
    let shared = c.session.shared();
    let st = shared.status.clone().unwrap_or_default();
    let p = c.core.pyramid();
    let (queued, flying) = p.fetcher.counts();
    egui::Grid::new("metrics").num_columns(2).show(ui, |ui| {
        let mut row = |a: &str, b: String| {
            ui.label(a);
            ui.monospace(b);
            ui.end_row();
        };
        row("Server", c.session.label().to_owned());
        row("Mode", st.mode.clone());
        row("Content id", st.content_id.chars().take(16).collect());
        row("Views", st.epoch.to_string());
        row(
            "Activity",
            format!(
                "{}{}",
                st.activity,
                if st.building { ", building" } else { "" }
            ),
        );
        row(
            "Tiles cached",
            format!(
                "{} ({:.1} MiB)",
                c.core.cache_len(),
                c.core.cache_bytes() as f64 / 1_048_576.0
            ),
        );
        row(
            "Tile requests",
            format!("{} ({queued} queued, {flying} in flight)", p.requested),
        );
        row(
            "Received",
            format!("{:.2} MiB", p.fetcher.wire_bytes() as f64 / 1_048_576.0),
        );
        row("Fetch errors", p.errors.to_string());
        row("Content id switches", c.core.switches.to_string());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::ClientMeta;
    use crate::tiles::Visibility;
    use sc_tiles::Kind;

    fn meta() -> ClientMeta {
        ClientMeta {
            dbu_per_micron: None,
            cid: "ab".repeat(32),
            world: sc_tiles::World {
                origin: [0, 0],
                log2_side: 10,
                zmax: 2,
            },
            die: None,
            // Listed out of order on purpose.
            groups: vec![4, sc_tiles::PLACEMENT, 0, 1, 2],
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
            sizes: Vec::new(),
            tech_kinds: vec![
                (0, Kind::Pins),
                (0, Kind::Wires),
                (1, Kind::Vias),
                (1, Kind::ViaBelow),
                (1, Kind::ViaAbove),
                (2, Kind::Obstructions),
                (2, Kind::Wires),
                (4, Kind::Wires),
            ],
        }
    }

    #[test]
    fn layer_panel_lists_technology_layers_in_order() {
        let m = meta();
        let style = crate::view_style::resolve(
            &crate::view_style::catalog_of(&m),
            true,
            crate::view_style::LayerScheme::Generated,
        );
        let rows = tech_rows(&m, &style);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        // Library order, only the layers that have tiles, none for the placement group.
        assert_eq!(names, ["met1", "via1", "met2", "met3"]);
        assert_eq!(
            rows.iter().map(|r| r.group).collect::<Vec<_>>(),
            [0, 1, 2, 4]
        );
        assert_eq!(
            rows.iter().map(|r| r.cut).collect::<Vec<_>>(),
            [false, true, false, false]
        );
        // The keys count the routing layers from the bottom; cut layers have none.
        assert_eq!(
            rows.iter().map(|r| r.key).collect::<Vec<_>>(),
            [Some(1), None, Some(2), Some(3)]
        );
        // The kinds in panel order: pins, wires, vias, obstructions.
        assert_eq!(rows[0].kinds, [Kind::Pins, Kind::Wires]);
        // A cut layer has no sub-toggle: the whole via is one switch.
        assert_eq!(rows[1].kinds, Vec::<Kind>::new());
        assert_eq!(rows[2].kinds, [Kind::Wires, Kind::Obstructions]);
        // The metals differ and a cut layer has the hue of the metal below it, drawn as a cross.
        assert_ne!(rows[0].color, rows[2].color);
        assert_eq!(rows[1].color, rows[0].color);
        assert_eq!(rows[3].color, style.technology(4).stroke.color);
        // Horizontal and vertical metals have patterns of different directions.
        assert_ne!(rows[0].pattern, rows[2].pattern);
        // A layer without a name keeps its index.
        let mut m = meta();
        m.tech.truncate(1);
        assert_eq!(tech_rows(&m, &style)[1].name, "L1");
    }

    fn vis(on: &[u16], off: &[(u16, Kind)]) -> Visibility {
        Visibility {
            mask: [true; crate::tiles::gpu::SLOTS],
            tech_on: on.iter().copied().collect(),
            tech_off: off.iter().copied().collect(),
            signal: true,
            power: true,
            obstructions: true,
        }
    }

    #[test]
    fn hidden_technology_layer_is_not_drawn_or_picked() {
        let p = sc_tiles::PLACEMENT;
        // Placement is always shown; a layer only while it is on.
        let v = vis(&[], &[]);
        assert!(v.shows(p, Kind::Instances));
        assert!(!v.shows(0, Kind::Wires));
        let v = vis(&[0], &[(0, Kind::Pins)]);
        assert!(v.shows(0, Kind::Wires) && v.shows(0, Kind::Obstructions));
        // A kind that is off on a layer, and only there.
        assert!(!v.shows(0, Kind::Pins));
        let v = vis(&[0, 1], &[(0, Kind::Pins)]);
        assert!(v.shows(1, Kind::Pins));
        // A via is one switch: the cut layer being on shows the cut and both enclosures, and
        // being off hides all three; the metal layers do not matter.
        let v = vis(&[1], &[]);
        assert!(
            [Kind::Vias, Kind::ViaBelow, Kind::ViaAbove]
                .iter()
                .all(|k| v.shows(1, *k))
        );
        let v = vis(&[0, 2], &[]);
        assert!(
            [Kind::Vias, Kind::ViaBelow, Kind::ViaAbove]
                .iter()
                .all(|k| !v.shows(1, *k))
        );
        // The global switch of vias hides the enclosures too.
        let mut v = vis(&[1], &[]);
        v.mask[crate::tiles::slot_of(Kind::Vias).unwrap()] = false;
        assert!(
            [Kind::Vias, Kind::ViaBelow, Kind::ViaAbove]
                .iter()
                .all(|k| !v.shows(1, *k))
        );
        // The global switch of a kind hides it on every layer.
        let mut v = vis(&[0], &[]);
        v.mask[crate::tiles::slot_of(Kind::Wires).unwrap()] = false;
        assert!(!v.shows(0, Kind::Wires) && v.shows(0, Kind::Vias));
        // Picking follows: a wire over an instance is not hit while its layer is off. The two are
        // blobs of different groups, tried topmost first as the canvas does.
        let tile = |layer: sc_tiles::Layer, object: u64, rect: [i32; 4]| sc_tiles::Tile {
            id: sc_tiles::TileId { z: 0, x: 0, y: 0 },
            vectors: vec![(
                layer,
                vec![sc_tiles::Feature {
                    layer,
                    object,
                    rect,
                }],
            )],
            rasters: vec![],
            labels: vec![],
        };
        let blobs = [
            (
                0u16,
                tile(
                    sc_tiles::Layer::on(Kind::Wires, 0),
                    (6 << 56) | 5,
                    [0, 40, 100, 60],
                ),
            ),
            (
                p,
                tile(sc_tiles::Layer::INSTANCES, (2 << 56) | 7, [0, 0, 100, 100]),
            ),
        ];
        let hit = |v: &Visibility| {
            blobs.iter().find_map(|(group, t)| {
                crate::tiles::pick(t, [50.0, 50.0], 0.0, &|k| v.shows(*group, k))
                    .map(|f| f.object >> 56)
            })
        };
        assert_eq!(hit(&vis(&[0], &[])), Some(6));
        assert_eq!(hit(&vis(&[], &[])), Some(2));
        assert_eq!(hit(&vis(&[0], &[(0, Kind::Wires)])), Some(2));
        // Instances switched off globally and the layer off: nothing.
        let mut none = vis(&[], &[]);
        none.mask[crate::tiles::slot_of(Kind::Instances).unwrap()] = false;
        assert_eq!(hit(&none), None);
    }

    #[test]
    fn picking_a_via_enclosure_selects_its_net() {
        use crate::tiles::net_of;
        // A via of net 0x04d2: the cut and both enclosures are in the group of the cut layer
        // (group 1); an enclosure that sticks out of the cut is hit and gives the net.
        let object = (8u64 << 56) | 0x04d2;
        let feat = |kind: Kind, rect: [i32; 4]| {
            let layer = sc_tiles::Layer::on(kind, 1);
            (
                layer,
                vec![sc_tiles::Feature {
                    layer,
                    object,
                    rect,
                }],
            )
        };
        let tile = sc_tiles::Tile {
            id: sc_tiles::TileId { z: 0, x: 0, y: 0 },
            vectors: vec![
                feat(Kind::ViaBelow, [-70, -35, 130, 95]),
                feat(Kind::ViaAbove, [-35, -70, 95, 130]),
                feat(Kind::Vias, [0, 0, 40, 40]),
            ],
            rasters: vec![],
            labels: vec![],
        };
        let v = vis(&[1], &[]);
        let at = |x: f64, y: f64, v: &Visibility| {
            crate::tiles::pick(&tile, [x, y], 0.0, &|k| v.shows(1, k))
        };
        // (-60, 80) is in the enclosure below only, (90, -60) in the enclosure above only.
        for (p, kind) in [
            ([-60.0, 80.0], Kind::ViaBelow),
            ([90.0, -60.0], Kind::ViaAbove),
        ] {
            let hit = at(p[0], p[1], &v).unwrap();
            assert_eq!(hit.layer.kind, kind);
            assert_eq!(net_of(hit.object), Some(0x04d2));
        }
        // The cut wins where it is.
        assert_eq!(at(20.0, 20.0, &v).unwrap().layer.kind, Kind::Vias);
        // With the cut layer off, or the vias switched off globally, the enclosures are not hit.
        assert!(at(-60.0, 80.0, &vis(&[], &[])).is_none());
        let mut off = vis(&[1], &[]);
        off.mask[crate::tiles::slot_of(Kind::Vias).unwrap()] = false;
        assert!(at(-60.0, 80.0, &off).is_none());
    }

    /// A tile with a regular wire, a special wire, a regular via and a special via side by side
    /// on layer 0, each in the kind of its class, and what `v` lets through at each of them: the
    /// object kind, or none.
    fn class_hits(v: &Visibility) -> [Option<u64>; 4] {
        let feat = |kind: Kind, object: u64, x: i32| {
            let layer = sc_tiles::Layer::on(kind, 0);
            (
                layer,
                vec![sc_tiles::Feature {
                    layer,
                    object,
                    rect: [x, 0, x + 10, 10],
                }],
            )
        };
        let tile = sc_tiles::Tile {
            id: sc_tiles::TileId { z: 0, x: 0, y: 0 },
            vectors: vec![
                feat(Kind::Wires, (6 << 56) | 1, 0),
                feat(Kind::SpecialWires, (7 << 56) | 2, 20),
                feat(Kind::Vias, (8 << 56) | 3, 40),
                feat(Kind::SpecialVias, (9 << 56) | 4, 60),
            ],
            rasters: vec![],
            labels: vec![],
        };
        [5.0, 25.0, 45.0, 65.0].map(|x| {
            crate::tiles::pick(&tile, [x, 5.0], 0.0, &|k| v.shows(0, k)).map(|f| f.object >> 56)
        })
    }

    #[test]
    fn pick_order_matches_draw_order() {
        // Where two kinds overlap, the pick is the one painted later (on top). The pairs are
        // the kinds of one group that overlap in a design.
        let paint_pos = |k: Kind| {
            crate::tiles::gpu::PAINT
                .iter()
                .position(|s| crate::tiles::gpu::ORDER[*s] == k)
                .unwrap()
        };
        for (a, b, group) in [
            (Kind::Macros, Kind::Instances, sc_tiles::PLACEMENT),
            (Kind::Wires, Kind::SpecialWires, 0),
            (Kind::Wires, Kind::Vias, 0),
            (Kind::SpecialWires, Kind::SpecialVias, 0),
            (Kind::Wires, Kind::SpecialVias, 0),
        ] {
            let feat = |kind: Kind, object: u64| {
                let layer = if kind.has_tech() {
                    sc_tiles::Layer::on(kind, 0)
                } else {
                    sc_tiles::Layer::placement(kind)
                };
                (
                    layer,
                    vec![sc_tiles::Feature {
                        layer,
                        object,
                        rect: [0, 0, 100, 100],
                    }],
                )
            };
            let tile = sc_tiles::Tile {
                id: sc_tiles::TileId { z: 0, x: 0, y: 0 },
                vectors: vec![feat(a, (2 << 56) | 1), feat(b, (2 << 56) | 2)],
                rasters: vec![],
                labels: vec![],
            };
            let v = vis(&[0], &[]);
            let hit = crate::tiles::pick(&tile, [50.0, 50.0], 0.0, &|k| v.shows(group, k)).unwrap();
            let top = if paint_pos(a) > paint_pos(b) { a } else { b };
            assert_eq!(hit.layer.kind, top, "{a:?} over {b:?}");
        }
    }

    #[test]
    fn power_off_hides_special_wires_and_vias_only() {
        let mut v = vis(&[0], &[]);
        assert_eq!(class_hits(&v), [Some(6), Some(7), Some(8), Some(9)]);
        v.power = false;
        assert_eq!(class_hits(&v), [Some(6), None, Some(8), None]);
        // Pins, obstructions and instances are of no class.
        for kind in [
            Kind::Pins,
            Kind::Obstructions,
            Kind::Instances,
            Kind::Macros,
        ] {
            assert!(
                v.shows(
                    if kind == Kind::Instances || kind == Kind::Macros {
                        sc_tiles::PLACEMENT
                    } else {
                        0
                    },
                    kind
                ),
                "{kind:?}"
            );
        }
        // On top of the layer: a layer that is off hides both classes.
        assert_eq!(class_hits(&vis(&[], &[])), [None; 4]);
    }

    #[test]
    fn obstructions_off_hides_obstructions_only() {
        // The switch is off by default, in the state of the panel and not in the test helper.
        assert!(!crate::tiles::Classes::default().obstructions);
        assert!(crate::tiles::Classes::default().signal && crate::tiles::Classes::default().power);
        let mut v = vis(&[0], &[]);
        assert!(v.shows(0, Kind::Obstructions));
        v.obstructions = false;
        assert!(!v.shows(0, Kind::Obstructions));
        // Every other kind is drawn as before.
        for kind in [
            Kind::Pins,
            Kind::Wires,
            Kind::SpecialWires,
            Kind::Vias,
            Kind::ViaBelow,
            Kind::SpecialVias,
        ] {
            assert!(v.shows(0, kind), "{kind:?}");
        }
        for kind in [Kind::Instances, Kind::Macros, Kind::Blockages, Kind::Rows] {
            assert!(v.shows(sc_tiles::PLACEMENT, kind), "{kind:?}");
        }
        // On: it still follows the layer and the kind switch of the layer.
        v.obstructions = true;
        assert!(!vis(&[], &[]).shows(0, Kind::Obstructions));
        assert!(!vis(&[0], &[(0, Kind::Obstructions)]).shows(0, Kind::Obstructions));
        // The other classes do not touch it.
        let mut w = vis(&[0], &[]);
        w.signal = false;
        w.power = false;
        assert!(w.shows(0, Kind::Obstructions));
    }

    #[test]
    fn signal_off_hides_regular_wires_and_vias_only() {
        let mut v = vis(&[0], &[]);
        v.signal = false;
        assert_eq!(class_hits(&v), [None, Some(7), None, Some(9)]);
        // Both off: no wiring, but the layer switches are not touched.
        v.power = false;
        assert_eq!(class_hits(&v), [None; 4]);
        assert!(v.shows(0, Kind::Pins));
        // The kind switch of a layer and the global switch hide the special counterpart too.
        let mut w = vis(&[0], &[(0, Kind::Wires)]);
        assert_eq!(class_hits(&w), [None, None, Some(8), Some(9)]);
        w = vis(&[0], &[]);
        w.mask[crate::tiles::slot_of(Kind::Vias).unwrap()] = false;
        assert_eq!(class_hits(&w), [Some(6), Some(7), None, None]);
    }

    #[test]
    fn at_a_raster_level_power_off_removes_the_special_raster_and_signal_off_the_regular_one() {
        // A coarse tile of a layer: one raster of regular wiring and one of special wiring, as
        // the builder stores them (each kind is its own layer).
        let layers = [
            sc_tiles::Layer::on(Kind::Wires, 0),
            sc_tiles::Layer::on(Kind::SpecialWires, 0),
            sc_tiles::Layer::on(Kind::ViaBelow, 1),
            sc_tiles::Layer::on(Kind::SpecialViaBelow, 1),
        ];
        let drawn = |v: &Visibility| -> Vec<Kind> {
            layers
                .iter()
                .filter(|l| v.shows(l.group(), l.kind))
                .map(|l| l.kind)
                .collect()
        };
        let mut v = vis(&[0, 1], &[]);
        assert_eq!(drawn(&v).len(), 4);
        v.power = false;
        assert_eq!(drawn(&v), [Kind::Wires, Kind::ViaBelow]);
        v.power = true;
        v.signal = false;
        assert_eq!(drawn(&v), [Kind::SpecialWires, Kind::SpecialViaBelow]);
    }

    #[test]
    fn picking_a_wire_selects_its_net() {
        use crate::tiles::{describe, net_of};
        for (kind, name) in [(6u64, "Wire"), (7, "Wire"), (8, "Via"), (9, "Via")] {
            let object = (kind << 56) | 0x04d2;
            assert_eq!(describe(object), (name, 0x04d2));
            assert_eq!(net_of(object), Some(0x04d2));
        }
        // Instances, pins, I/O pins, blockages, rows and obstructions are not nets.
        for kind in [1u64, 2, 3, 4, 5, 10, 11] {
            assert_eq!(net_of((kind << 56) | 9), None, "{kind}");
        }
        assert_eq!(describe(10 << 56).0, "Obstruction");
    }

    /// The flags of a table: `r` a routing layer, `c` a cut, `.` neither.
    fn flags(table: &str) -> (Vec<bool>, Vec<bool>) {
        (
            table.chars().map(|c| c == 'r').collect(),
            table.chars().map(|c| c == 'c').collect(),
        )
    }

    #[test]
    fn key_map_counts_routing_layers_bottom_up_with_the_cut_above() {
        // sky130: li1, mcon, met1, via, met2, via2, met3, via3, met4, via4, met5.
        let (r, c) = flags("rcrcrcrcrcr");
        let keys = layer_keys(&r, &c);
        let key = |n: u8| keys.iter().find(|k| k.key == n).copied();
        assert_eq!(
            key(1),
            Some(LayerKey {
                key: 1,
                routing: 0,
                cut: Some(1)
            })
        );
        assert_eq!(
            key(2),
            Some(LayerKey {
                key: 2,
                routing: 2,
                cut: Some(3)
            })
        );
        // The top metal has no cut above it, and there is no key beyond the last layer.
        assert_eq!(
            key(6),
            Some(LayerKey {
                key: 6,
                routing: 10,
                cut: None
            })
        );
        assert_eq!(key(7), None);
        assert_eq!(keys.len(), 6);
        // Twelve routing layers: the first ten have keys, the tenth is the key 0.
        let (r, c) = flags(&"rc".repeat(12));
        let keys = layer_keys(&r, &c);
        assert_eq!(keys.len(), 10);
        assert_eq!(
            keys[9],
            LayerKey {
                key: 10,
                routing: 18,
                cut: Some(19)
            }
        );
        // Layers that are neither routing nor cut are skipped; a routing layer followed by one
        // has no cut.
        let (r, c) = flags(".rr.rc");
        let keys = layer_keys(&r, &c);
        assert_eq!(
            keys,
            [
                LayerKey {
                    key: 1,
                    routing: 1,
                    cut: None
                },
                LayerKey {
                    key: 2,
                    routing: 2,
                    cut: None
                },
                LayerKey {
                    key: 3,
                    routing: 4,
                    cut: Some(5)
                },
            ]
        );
        // No technology layers: no keys.
        assert_eq!(layer_keys(&[], &[]), Vec::new());
    }

    #[test]
    fn a_key_sets_the_layer_and_its_cut_to_the_same_state() {
        // li1, mcon, met1, via, met2: the key 1 is li1 with mcon, the key 2 met1 with via.
        let (r, c) = flags("rcrcr");
        let keys = layer_keys(&r, &c);
        let mut on: std::collections::BTreeSet<u16> = std::collections::BTreeSet::new();
        toggle_key(&mut on, &keys, 1);
        assert_eq!(on.iter().copied().collect::<Vec<_>>(), [0, 1]);
        toggle_key(&mut on, &keys, 1);
        assert!(on.is_empty());
        // A mixed pair (only the cut on) follows the routing layer: it goes on, both on.
        on.insert(1);
        toggle_key(&mut on, &keys, 1);
        assert_eq!(on.iter().copied().collect::<Vec<_>>(), [0, 1]);
        // A mixed pair (only the routing layer on) goes off, both off.
        on.remove(&1);
        toggle_key(&mut on, &keys, 1);
        assert!(on.is_empty());
        // Other layers stay as they are; a key without a layer does nothing.
        on.insert(4);
        toggle_key(&mut on, &keys, 2);
        assert_eq!(on.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
        toggle_key(&mut on, &keys, 9);
        assert_eq!(on.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
    }
}
