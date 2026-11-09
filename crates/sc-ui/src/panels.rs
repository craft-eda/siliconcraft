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
use crate::model::{Connected, LAYER_NAMES, Model};
use crate::session::Link;

pub struct Panels<'a> {
    pub model: &'a mut Model,
    pub diagnostics: &'a [String],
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
                let out = canvas::show(ui, c, self.model.tool, fit);
                self.model.pointer = out.pointer;
                self.model.last_canvas = Some(ui.min_rect());
            }
            Panel::Layers => layers(ui, c),
            Panel::Hierarchy => hierarchy(ui, c),
            Panel::Properties => properties(ui, c),
            Panel::Console => console(ui, c),
            Panel::History => history(ui, c),
            Panel::Diagnostics => diagnostics(ui, c, self.diagnostics),
            Panel::Metrics => metrics(ui, c),
            Panel::TimingPaths | Panel::PathInspector | Panel::SlackHistogram => {
                ui.weak("Timing is not served by this session.");
                ui.weak("The server gives tiles, the design objects and commands; timing views need a timing endpoint.");
            }
        }
    }
}

fn not_connected(ui: &mut egui::Ui, model: &mut Model) {
    let rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(rect, 0.0, egui::Color32::BLACK);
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
                .color(egui::Color32::LIGHT_GRAY),
        );
        if let Some(e) = &model.open_error {
            child.colored_label(egui::Color32::from_rgb(255, 120, 90), e);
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

fn layers(ui: &mut egui::Ui, c: &mut Connected) {
    let st = style_for(ui.ctx());
    let colors = [
        (st.object(ObjectRole::Row).stroke.color, true),
        (st.object(ObjectRole::Bound).stroke.color, false),
        (st.object(ObjectRole::Cell).stroke.color, true),
        (st.object(ObjectRole::Macro).stroke.color, false),
        (st.object(ObjectRole::Timing).stroke.color, false),
    ];
    ui.horizontal(|ui| {
        if ui.small_button("Show all").clicked() {
            c.mask = [true; 5];
        }
        if ui.small_button("Hide all").clicked() {
            c.mask = [false; 5];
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
                swatch(ui, colors[i].0, colors[i].1);
                ui.label(*name);
            },
        );
    }
    ui.separator();
    ui.checkbox(&mut c.labels, "Instance names at the finest level");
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

fn hierarchy(ui: &mut egui::Ui, c: &mut Connected) {
    ui.horizontal(|ui| {
        let r = ui.add(
            singleline(&mut c.search.text)
                .hint_text("Search instances and nets")
                .desired_width(ui.available_width() - 60.0),
        );
        let go = ui.button("Find").clicked()
            || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        if go {
            c.run_search();
        }
    });
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if !c.search.asked.is_empty() {
                ui.strong(format!("Results for \"{}\"", c.search.asked));
                if let Some(e) = &c.search.error {
                    ui.colored_label(egui::Color32::from_rgb(255, 120, 90), e);
                }
                let items = c.search.items.clone();
                for e in &items {
                    if ui.selectable_label(false, entry_label(e)).clicked() {
                        if e.kind == "net" {
                            c.show_net(&e.name);
                        } else {
                            c.select(&e.kind, e.id);
                        }
                    }
                }
                if c.search.loading {
                    ui.weak("searching...");
                } else if c.search.next.is_some() && ui.small_button("more").clicked() {
                    c.more_search();
                } else if items.is_empty() {
                    ui.weak("nothing found");
                }
                ui.separator();
            }
            tree_level(ui, c, None, 0);
        });
}

fn properties(ui: &mut egui::Ui, c: &mut Connected) {
    let Some(p) = c.props.clone() else {
        match &c.pick {
            Some(k) => ui.weak(format!("{} {}: loading...", k.kind, k.id)),
            None => ui.weak("Click an object on the canvas or in the hierarchy."),
        };
        return;
    };
    ui.strong(format!("{} {}", p.kind, p.name));
    egui::Grid::new("props")
        .num_columns(2)
        .striped(true)
        .show(ui, |ui| {
            ui.label("row");
            ui.monospace(p.id.to_string());
            ui.end_row();
            if let Some(r) = p.rect {
                ui.label("box (DBU)");
                ui.monospace(format!("{} {} {} {}", r[0], r[1], r[2], r[3]));
                ui.end_row();
            }
            for f in &p.fields {
                ui.label(&f.name);
                ui.monospace(&f.value);
                ui.end_row();
            }
        });
    ui.horizontal(|ui| {
        if let Some(r) = p.rect
            && ui.button("Zoom to").clicked()
        {
            let w = f64::from(r[2] - r[0]).max(1.0);
            let h = f64::from(r[3] - r[1]).max(1.0);
            c.cam.center = [
                f64::midpoint(f64::from(r[0]), f64::from(r[2])),
                f64::midpoint(f64::from(r[1]), f64::from(r[3])),
            ];
            c.cam.scale = (c.fit.scale * 0.5).max(300.0 / w.max(h));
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
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Link::Down(why) = &shared.link {
                ui.colored_label(
                    egui::Color32::from_rgb(255, 120, 90),
                    format!("Disconnected: {why}"),
                );
            }
            if let Some(st) = &shared.status {
                if let Some(e) = &st.build_error {
                    ui.colored_label(
                        egui::Color32::from_rgb(255, 120, 90),
                        format!(
                            "Pyramid build failed: {}",
                            e["message"].as_str().unwrap_or("")
                        ),
                    );
                }
                if let Some(f) = &st.failed {
                    ui.colored_label(
                        egui::Color32::from_rgb(255, 120, 90),
                        format!("The session stopped: {f}"),
                    );
                }
            }
            for d in own.iter().chain(c.errors.iter()) {
                ui.label(d);
            }
            if shared.observations.is_empty() && own.is_empty() && c.errors.is_empty() {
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
