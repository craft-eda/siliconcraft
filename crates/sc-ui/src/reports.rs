// Only bounded sample counts/times are converted into logical screen coordinates.
#![allow(clippy::cast_precision_loss)]
//! Fixture-backed timing report panels using the shared native widgets and typography.
use crate::model::{
    Model,
    timing::{self, Check, Group, Kind, Role},
};
use egui::{Align, Color32, FontId, Layout, Pos2, Rect, Response, RichText, Sense, Stroke, Vec2};

fn role(ui: &egui::Ui, value: Role) -> Color32 {
    let dark = ui.visuals().dark_mode;
    let rgb = match (value, dark) {
        (Role::Clock, true) => (105, 149, 254),
        (Role::Cell, true) => (10, 154, 128),
        (Role::Net, true) => (122, 229, 203),
        (Role::Adjustment | Role::Met, true) => (152, 152, 152),
        (Role::Bad, true) => (255, 103, 86),
        (Role::Clock, false) => (39, 77, 234),
        (Role::Cell, false) => (7, 129, 109),
        (Role::Net, false) => (0, 60, 54),
        (Role::Adjustment | Role::Met, false) => (96, 96, 96),
        (Role::Bad, false) => (183, 40, 24),
    };
    Color32::from_rgb(rgb.0, rgb.1, rgb.2)
}
fn cell(ui: &mut egui::Ui, text: &str, width: f32, numeric: bool, color: Option<Color32>) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
    let padding = if width <= 24.0 { 2.0 } else { 8.0 };
    let number = numeric
        && text
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, '−' | '-' | '+' | '–'));
    let header = [
        "Point",
        "Endpoint",
        "Startpoint",
        "Cell",
        "Group",
        "Profile",
    ]
    .contains(&text)
        || numeric && !number;
    let font = if number || text.contains('/') || width <= 24.0 {
        FontId::monospace(12.0)
    } else {
        FontId::proportional(if header { 11.0 } else { 12.0 })
    };
    let mut label = text.to_string();
    let mut count = text.chars().count();
    while ui
        .painter()
        .layout_no_wrap(label.clone(), font.clone(), Color32::WHITE)
        .size()
        .x
        > width - 2.0 * padding
        && count > 0
    {
        count -= 1;
        label = if text.contains('/') {
            format!(
                "…{}",
                text.chars()
                    .rev()
                    .take(count)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect::<String>()
            )
        } else {
            format!("{}…", text.chars().take(count).collect::<String>())
        };
    }
    if ui
        .painter()
        .layout_no_wrap(label.clone(), font.clone(), Color32::WHITE)
        .size()
        .x
        > width - 2.0 * padding
    {
        label.clear();
    }
    let painter = ui.painter().with_clip_rect(rect);
    painter.text(
        if width <= 16.0 {
            rect.center()
        } else if numeric {
            rect.right_center() - Vec2::new(padding, 0.0)
        } else {
            rect.left_center() + Vec2::new(padding, 0.0)
        },
        if width <= 16.0 {
            egui::Align2::CENTER_CENTER
        } else if numeric {
            egui::Align2::RIGHT_CENTER
        } else {
            egui::Align2::LEFT_CENTER
        },
        label,
        font,
        color.unwrap_or(ui.visuals().text_color()),
    );
    response.on_hover_text(text);
}

fn line(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    columns: &[(&str, f32, bool)],
    selected: bool,
    muted: bool,
) -> Response {
    let background = ui.painter().add(egui::Shape::Noop);
    let width = columns.iter().map(|c| c.1).sum::<f32>();
    let inner = ui.push_id(id, |ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(width, 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for &(text, width, numeric) in columns {
                    cell(
                        ui,
                        text,
                        width,
                        numeric,
                        if muted {
                            Some(ui.visuals().weak_text_color())
                        } else {
                            None
                        },
                    );
                }
            },
        )
    });
    let response = inner.inner.response.interact(Sense::click());
    let fill = if selected {
        ui.visuals().widgets.inactive.bg_fill
    } else if response.hovered() {
        ui.visuals().widgets.hovered.bg_fill
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().set(
        background,
        egui::Shape::rect_filled(response.rect, 0.0, fill),
    );
    if selected {
        ui.painter().rect_filled(
            Rect::from_min_size(response.rect.min, Vec2::new(2.0, 24.0)),
            0.0,
            ui.visuals().selection.stroke.color,
        );
    }
    response
}
fn band(ui: &mut egui::Ui, label: &str, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, 0.0, ui.visuals().faint_bg_color);
    ui.painter().text(
        rect.left_center() + Vec2::new(8.0, 0.0),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.0),
        ui.visuals().text_color(),
    );
}

#[allow(clippy::too_many_lines)] // Keep the domain layout and its local callbacks together.
pub fn paths(ui: &mut egui::Ui, model: &mut Model) {
    if model.timing.check != Check::Setup || model.scenario != "func_ss" {
        ui.label("Endpoint distribution unavailable for this scenario/check.");
        return;
    }
    ui.horizontal(|ui| {
        ui.add_sized(
            [260.0, 24.0],
            super::singleline(&mut model.path_filter).hint_text("Filter endpoints or startpoints…"),
        );
        ui.label("clk · setup");
        if model.histogram_filter.is_some() && ui.small_button("All endpoints").clicked() {
            model.histogram_filter = None;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.small_button("Copy CSV").clicked() {
                let csv = std::iter::once("endpoint,startpoint,slack_ns\n".to_string())
                    .chain(model.endpoints.iter().map(|e| {
                        format!(
                            "{},{},{}{}.{:06}\n",
                            e.name,
                            e.startpoint,
                            if e.slack_fs < 0 { "-" } else { "" },
                            e.slack_fs.abs() / 1_000_000,
                            e.slack_fs.abs() % 1_000_000
                        )
                    }))
                    .collect::<String>();
                ui.ctx().copy_text(csv);
            }
            ui.label(format!(
                "{} paths · {}",
                model.endpoints.len(),
                model.scenario
            ));
        });
    });
    let filter = model.path_filter.to_lowercase();
    let indices: Vec<_> = model
        .endpoints
        .iter()
        .filter(|e| {
            let bin = timing::bin_index(e.slack_fs);
            model
                .histogram_filter
                .is_none_or(|selected| selected == bin)
                && (e.name.to_lowercase().contains(&filter)
                    || e.startpoint.to_lowercase().contains(&filter))
        })
        .map(|e| e.index)
        .collect();
    let mut clicked = None;
    egui::ScrollArea::horizontal()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_min_width(984.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            line(
                ui,
                "timing-header",
                &[
                    ("Endpoint", 330.0, false),
                    ("Startpoint", 310.0, false),
                    ("Group", 64.0, false),
                    ("Slack · ns", 88.0, true),
                    ("Required · ns", 96.0, true),
                    ("Arrival · ns", 96.0, true),
                ],
                false,
                false,
            );
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show_rows(ui, 24.0, indices.len(), |ui, range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for n in range {
                        let index = indices[n];
                        let endpoint = &model.endpoints[index];
                        let slack = timing::ns(endpoint.slack_fs / 1000, false);
                        let required = if index == 0 {
                            timing::ns(model.timing.required_ps, false)
                        } else {
                            "–".into()
                        };
                        let arrival = if index == 0 {
                            timing::ns(model.timing.arrival_ps, false)
                        } else {
                            "–".into()
                        };
                        let response = line(
                            ui,
                            endpoint.index,
                            &[
                                (&endpoint.name, 330.0, false),
                                (&endpoint.startpoint, 310.0, false),
                                ("clk", 64.0, false),
                                (&slack, 88.0, true),
                                (&required, 96.0, true),
                                (&arrival, 96.0, true),
                            ],
                            model.selected_endpoint == Some(index),
                            false,
                        );
                        if response.clicked() {
                            clicked = Some(index);
                        }
                        response.on_hover_text(if index == 0 {
                            "Detailed timing rows available"
                        } else {
                            "Slack sample; detailed timing rows unavailable"
                        });
                    }
                });
        });
    if let Some(index) = clicked {
        model.select_endpoint(index);
    }
}

#[allow(clippy::too_many_lines)] // Keep the domain layout and its local callbacks together.
fn budget(ui: &mut egui::Ui, model: &mut Model) {
    let rows = model.timing.budget();
    let width = ui.available_width().max(300.0);
    let mut picked = None;
    let (area, _) = ui.allocate_exact_size(Vec2::new(width, 31.0), Sense::hover());
    for (row_index, segments) in rows.iter().enumerate() {
        let y = area.top() + row_index as f32 * 17.0;
        ui.painter().text(
            Pos2::new(area.left(), y + 7.0),
            egui::Align2::LEFT_CENTER,
            if row_index == 0 { "Launch" } else { "Capture" },
            FontId::proportional(12.0),
            ui.visuals().text_color(),
        );
        let plot = (width - 72.0).max(100.0);
        let rect = Rect::from_min_size(Pos2::new(area.left() + 72.0, y), Vec2::new(plot, 14.0));
        let zeros = segments.iter().filter(|s| s.value_ps == 0).count() as f32;
        let total = segments.iter().map(|s| s.value_ps.abs()).sum::<i64>() as f32;
        let available = (plot - zeros * 2.0).max(0.0);
        let mut x = rect.left();
        for (index, segment) in segments.iter().enumerate() {
            let w = if segment.value_ps == 0 {
                2.0
            } else {
                available * segment.value_ps.abs() as f32 / total
            };
            let block = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(w, 14.0));
            let response = ui.interact(
                block,
                ui.scope_id().with(("budget", row_index, index)),
                Sense::click(),
            );
            ui.painter().rect_filled(block, 0.0, role(ui, segment.role));
            let selected = model.report_row.is_some_and(|r| segment.rows.contains(&r));
            if response.hovered() || selected || response.has_focus() {
                ui.painter().rect_stroke(
                    block,
                    0.0,
                    Stroke::new(2.0, ui.visuals().selection.stroke.color),
                    egui::StrokeKind::Inside,
                );
            }
            let original = &segment.label;
            let mut keep = original.chars().count();
            let mut label = original.clone();
            while !label.is_empty()
                && ui
                    .painter()
                    .layout_no_wrap(label.clone(), FontId::proportional(12.0), Color32::BLACK)
                    .size()
                    .x
                    > w - 8.0
            {
                keep = keep.saturating_sub(1);
                label = if keep == 0 {
                    String::new()
                } else {
                    format!("{}…", original.chars().take(keep).collect::<String>())
                };
            }
            if !label.is_empty() {
                ui.painter().text(
                    block.left_center() + Vec2::new(4.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(12.0),
                    Color32::from_rgb(16, 21, 28),
                );
            }
            let tooltip = format!(
                "{} · value = {} ns{}",
                segment.detail,
                timing::ns(segment.value_ps, true),
                if segment.value_ps == 0 {
                    " · zero marker, no delay"
                } else {
                    ""
                }
            );
            if response.clicked() || response.double_clicked() {
                picked = segment.rows.first().copied();
                if response.double_clicked()
                    && let Some(index) = segment.rows.first()
                {
                    model.fit_row(*index);
                }
            }
            response.on_hover_text(tooltip);
            x += w;
        }
    }
    if let Some(index) = picked {
        model.probe_row(index);
    }
}

pub fn inspector(ui: &mut egui::Ui, model: &mut Model) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| inspector_body(ui, model));
}
#[allow(clippy::too_many_lines)] // Keep the domain layout and its local callbacks together.
fn inspector_body(ui: &mut egui::Ui, model: &mut Model) {
    ui.horizontal(|ui| {
        ui.label("Check");
        let mut check = model.timing.check;
        egui::ComboBox::from_id_salt("path-check")
            .selected_text(if check == Check::Setup {
                "Setup · func_ss"
            } else {
                "Hold · func_ff"
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut check, Check::Setup, "Setup · func_ss");
                ui.selectable_value(&mut check, Check::Hold, "Hold · func_ff");
            });
        if check != model.timing.check {
            model.choose_fixture(check);
        }
        if ui
            .add_enabled(
                model.path_is_mapped(),
                egui::Button::new("Fit path").small(),
            )
            .on_hover_text("Fit all mapped path cells in the visible canvas")
            .clicked()
        {
            model.fit_path();
        }
        ui.checkbox(&mut model.show_nets, "Nets");
    });
    if !model.detail_available {
        ui.strong("Detailed path unavailable");
        if let Some(index) = model.selected_endpoint {
            let endpoint = &model.endpoints[index];
            ui.label(&endpoint.name);
            ui.monospace(format!(
                "Slack {} ns",
                timing::ns(endpoint.slack_fs / 1000, false)
            ));
        }
        ui.weak("This endpoint has a slack sample but no detailed fixture.");
        return;
    }
    let path = model.timing.clone();
    let startpoint = format!("{} (rising edge, clk)", path.startpoint);
    let endpoint = format!("{} (rising edge, clk)", path.endpoint);
    egui::Grid::new("path-metadata")
        .num_columns(2)
        .min_row_height(16.0)
        .spacing([8.0, 2.0])
        .show(ui, |ui| {
            for (label, value) in [
                ("Startpoint", startpoint.as_str()),
                ("Endpoint", endpoint.as_str()),
                ("Path group", "clk"),
                (
                    "Check",
                    if path.check == Check::Setup {
                        "Setup (max delay)"
                    } else {
                        "Hold (min delay)"
                    },
                ),
                ("Scenario", path.scenario),
            ] {
                ui.weak(label);
                ui.add(egui::Label::new(RichText::new(value).size(12.0)).truncate())
                    .on_hover_text(value);
                ui.end_row();
            }
        });
    ui.add_space(8.0);
    budget(ui, model);
    ui.add_space(6.0);
    let max = path
        .rows
        .iter()
        .map(|r| r.path_ps)
        .max()
        .unwrap_or(1)
        .max(1) as f32
        / 0.95;
    let mut picked = None;
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            line(
                ui,
                "path-header",
                &[
                    ("", 18.0, false),
                    ("Point", 190.0, false),
                    ("Cell", 76.0, false),
                    ("Trans(ns)", 68.0, true),
                    ("Incr (ns)", 64.0, true),
                    ("Path (ns)", 68.0, true),
                    ("", 16.0, false),
                    ("Profile", 120.0, false),
                ],
                false,
                false,
            );
            for group in [Group::Launch, Group::Data, Group::Capture] {
                band(ui, group.label(), 620.0);
                for (index, row) in path
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.group == group)
                {
                    if row.kind == Kind::Net && !model.show_nets {
                        continue;
                    }
                    let stage = row.stage.map_or_else(String::new, |v| v.to_string());
                    let trans = row
                        .trans_ps
                        .map_or_else(|| "–".into(), |v| timing::ns(v, false));
                    let incr = timing::ns(row.incr_ps, row.kind == Kind::Adjustment);
                    let value = timing::ns(row.path_ps, false);
                    let edge = row.edge.map_or_else(String::new, |v| v.to_string());
                    let background = ui.painter().add(egui::Shape::Noop);
                    let inner = ui.allocate_ui_with_layout(
                        Vec2::new(620.0, 24.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            for (text, width, numeric) in [
                                (stage.as_str(), 18.0, true),
                                (row.point, 190.0, false),
                                (row.cell, 76.0, false),
                                (trans.as_str(), 68.0, true),
                                (incr.as_str(), 64.0, true),
                                (value.as_str(), 68.0, true),
                                (edge.as_str(), 16.0, false),
                            ] {
                                cell(
                                    ui,
                                    text,
                                    width,
                                    numeric,
                                    if row.kind == Kind::Net {
                                        Some(ui.visuals().weak_text_color())
                                    } else {
                                        None
                                    },
                                );
                            }
                            ui.add_space(4.0);
                            let (area, response) =
                                ui.allocate_exact_size(Vec2::new(112.0, 24.0), Sense::hover());
                            if row.incr_ps != 0 {
                                let left = ((row.path_ps - row.incr_ps).min(row.path_ps) as f32
                                    / max
                                    * 112.0)
                                    .clamp(0.0, 112.0);
                                let w = (row.incr_ps.abs() as f32 / max * 112.0)
                                    .max(2.0)
                                    .min(112.0 - left);
                                ui.painter().rect_filled(
                                    Rect::from_min_size(
                                        Pos2::new(area.left() + left, area.center().y - 3.0),
                                        Vec2::new(w, 6.0),
                                    ),
                                    0.0,
                                    role(
                                        ui,
                                        if row.kind == Kind::Adjustment {
                                            Role::Adjustment
                                        } else if row.group != Group::Data {
                                            Role::Clock
                                        } else if row.kind == Kind::Net {
                                            Role::Net
                                        } else {
                                            Role::Cell
                                        },
                                    ),
                                );
                            }
                            response.on_hover_text(format!(
                                "{}: {} to {} ns",
                                row.point,
                                timing::ns(row.path_ps - row.incr_ps, false),
                                value
                            ));
                            ui.add_space(4.0);
                        },
                    );
                    let response = inner.response.interact(Sense::click());
                    let selected = model.report_row == Some(index);
                    ui.painter().set(
                        background,
                        egui::Shape::rect_filled(
                            response.rect,
                            0.0,
                            if selected {
                                ui.visuals().widgets.inactive.bg_fill
                            } else if response.hovered() {
                                ui.visuals().widgets.hovered.bg_fill
                            } else {
                                Color32::TRANSPARENT
                            },
                        ),
                    );
                    if selected {
                        ui.painter().rect_filled(
                            Rect::from_min_size(response.rect.min, Vec2::new(2.0, 24.0)),
                            0.0,
                            ui.visuals().selection.stroke.color,
                        );
                    }
                    if response.clicked() {
                        picked = Some(index);
                    }
                    if response.double_clicked() {
                        picked = Some(index);
                        model.fit_row(index);
                    }
                    response.on_hover_text(row.point);
                }
                let last = path
                    .rows
                    .iter()
                    .rfind(|r| r.group == group)
                    .map_or(0, |r| r.path_ps);
                line(
                    ui,
                    ("subtotal", group.label()),
                    &[
                        (
                            if group == Group::Launch {
                                "launch clock arrival time"
                            } else if group == Group::Data {
                                "data arrival time"
                            } else {
                                "data required time"
                            },
                            416.0,
                            false,
                        ),
                        (&timing::ns(last, false), 68.0, true),
                        ("", 136.0, false),
                    ],
                    false,
                    false,
                );
            }
            band(ui, "Result (ns)", 620.0);
            let items = if path.check == Check::Setup {
                [
                    ("data required time", path.required_ps),
                    ("data arrival time", -path.arrival_ps),
                ]
            } else {
                [
                    ("data arrival time", path.arrival_ps),
                    ("data required time", -path.required_ps),
                ]
            };
            for (label, value) in items {
                line(
                    ui,
                    label,
                    &[
                        (label, 416.0, false),
                        (&timing::ns(value, false), 68.0, true),
                        ("", 136.0, false),
                    ],
                    false,
                    false,
                );
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                cell(
                    ui,
                    if path.slack_ps < 0 {
                        "slack (VIOLATED)"
                    } else {
                        "slack (MET)"
                    },
                    416.0,
                    false,
                    None,
                );
                cell(
                    ui,
                    &timing::ns(path.slack_ps, false),
                    72.0,
                    true,
                    if path.slack_ps < 0 {
                        Some(role(ui, Role::Bad))
                    } else {
                        None
                    },
                );
            });
        });
    if let Some(index) = picked {
        model.probe_row(index);
    }
}

#[allow(clippy::too_many_lines)] // Keep the domain layout and its local callbacks together.
pub fn histogram(ui: &mut egui::Ui, model: &mut Model) {
    if model.timing.check != Check::Setup || model.scenario != "func_ss" {
        ui.label("Endpoint distribution unavailable for this scenario/check.");
        return;
    }
    if model.histogram_drilldown {
        let index = model.histogram_filter.unwrap_or(0);
        let bins = timing::histogram(&model.endpoints);
        let ids = &bins[index];
        ui.horizontal_wrapped(|ui| {
            if ui.small_button("Histogram").clicked() {
                model.histogram_drilldown = false;
            }
            ui.label(if index == 22 {
                "≥ 0.800 ns".into()
            } else {
                format!(
                    "[{:.2}, {:.2}) ns",
                    -0.3 + index as f64 * 0.05,
                    -0.25 + index as f64 * 0.05
                )
            });
            ui.label(format!("{} endpoints", ids.len()));
        });
        let mut chosen = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        line(
            ui,
            "bin-header",
            &[("Endpoint", 500.0, false), ("Slack · ns", 100.0, true)],
            false,
            false,
        );
        egui::ScrollArea::both().show_rows(ui, 24.0, ids.len(), |ui, range| {
            for n in range {
                let id = ids[n];
                let e = &model.endpoints[id];
                if line(
                    ui,
                    id,
                    &[
                        (&e.name, 500.0, false),
                        (&timing::ns(e.slack_fs / 1000, false), 100.0, true),
                    ],
                    model.selected_endpoint == Some(id),
                    false,
                )
                .clicked()
                {
                    chosen = Some(id);
                }
            }
        });
        if let Some(id) = chosen {
            model.select_endpoint(id);
        }
        return;
    }
    let bins = timing::histogram(&model.endpoints);
    let violating = model.endpoints.iter().filter(|e| e.slack_fs < 0).count();
    let tns = model
        .endpoints
        .iter()
        .filter(|e| e.slack_fs < 0)
        .map(|e| e.slack_fs)
        .sum::<i64>();
    let wns = model
        .endpoints
        .iter()
        .map(|e| e.slack_fs)
        .min()
        .unwrap_or(0);
    ui.horizontal_wrapped(|ui| {
        ui.strong("Slack · ns");
        ui.label(format!("{} endpoints", model.endpoints.len()));
        ui.checkbox(&mut model.histogram_counts, "Counts");
        ui.checkbox(&mut model.histogram_log, "Log count");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.monospace(format!(
                "WNS {:.3}   TNS {:.3}   {} violating",
                wns as f64 / 1_000_000.0,
                tns as f64 / 1_000_000.0,
                violating
            ));
        });
    });
    let width = ui.available_width().max(300.0);
    let height = (ui.available_height() - 22.0).max(100.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let plot = Rect::from_min_max(
        rect.min + Vec2::new(40.0, 18.0),
        rect.max - Vec2::new(18.0, 28.0),
    );
    let count_max = bins.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let limit = if model.histogram_log {
        10_f32.powf((count_max as f32).log10().ceil())
    } else {
        (count_max as f32 / 50.0).ceil().max(1.0) * 50.0
    };
    let scale = |count: f32| {
        if model.histogram_log {
            count.ln_1p() / limit.ln_1p()
        } else {
            count / limit
        }
    };
    let text = ui.visuals().weak_text_color();
    let ticks: Vec<f32> = if model.histogram_log {
        [0.0, 1.0, 10.0, 100.0, 1000.0]
            .into_iter()
            .filter(|v| *v <= limit)
            .collect()
    } else {
        (0..=5).map(|i| limit * i as f32 / 5.0).collect()
    };
    for count in ticks {
        let y = plot.bottom() - scale(count) * plot.height();
        ui.painter().line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
        );
        ui.painter().text(
            Pos2::new(plot.left() - 7.0, y),
            egui::Align2::RIGHT_CENTER,
            format!("{count:.0}"),
            FontId::monospace(11.0),
            text,
        );
    }
    ui.painter().text(
        Pos2::new(plot.left() - 7.0, rect.top()),
        egui::Align2::RIGHT_TOP,
        "Count",
        FontId::proportional(11.0),
        text,
    );
    let negative = Color32::from_rgb(207, 133, 130);
    let positive = Color32::from_rgb(98, 164, 174);
    let slot = plot.width() / 23.0;
    let mut clicked = None;
    for (index, bin) in bins.iter().enumerate() {
        let top = plot.bottom() - scale(bin.len() as f32) * plot.height();
        let bar = Rect::from_min_max(
            Pos2::new(plot.left() + index as f32 * slot + 1.0, top),
            Pos2::new(plot.left() + (index + 1) as f32 * slot - 1.0, plot.bottom()),
        );
        let hit = Rect::from_min_max(
            Pos2::new(bar.left(), plot.top()),
            Pos2::new(bar.right(), plot.bottom()),
        );
        let response = ui.interact(
            hit,
            ui.scope_id().with(("histogram-bin", index)),
            Sense::click(),
        );
        ui.painter()
            .rect_filled(bar, 0.0, if index < 6 { negative } else { positive });
        if model.histogram_selection == Some(index) || response.hovered() {
            ui.painter().rect_stroke(
                bar,
                0.0,
                Stroke::new(2.0, ui.visuals().selection.stroke.color),
                egui::StrokeKind::Inside,
            );
        }
        if model.histogram_counts {
            ui.painter().text(
                Pos2::new(bar.center().x, (bar.top() - 2.0).max(plot.top() + 10.0)),
                egui::Align2::CENTER_BOTTOM,
                bin.len().to_string(),
                FontId::monospace(10.0),
                ui.visuals().text_color(),
            );
        }
        if response.clicked() {
            clicked = Some(index);
        }
        response.on_hover_text(format!(
            "{} · {} endpoints",
            if index == 22 {
                "≥ 0.800 ns".into()
            } else {
                format!(
                    "[{:.2}, {:.2}) ns",
                    -0.3 + index as f64 * 0.05,
                    -0.25 + index as f64 * 0.05
                )
            },
            bin.len()
        ));
    }
    let zero = plot.left() + 6.0 * slot;
    ui.painter().line_segment(
        [Pos2::new(zero, plot.top()), Pos2::new(zero, plot.bottom())],
        Stroke::new(1.0, ui.visuals().text_color()),
    );
    for (index, label) in [
        (0, "−0.30"),
        (6, "0"),
        (11, "0.25"),
        (16, "0.50"),
        (21, "0.75"),
        (22, "≥0.80"),
    ] {
        ui.painter().text(
            Pos2::new(plot.left() + index as f32 * slot, plot.bottom() + 7.0),
            egui::Align2::CENTER_TOP,
            label,
            FontId::monospace(11.0),
            text,
        );
    }
    ui.weak("Bin width 0.05 ns");
    if let Some(index) = clicked {
        model.select_bin(index);
    }
}
