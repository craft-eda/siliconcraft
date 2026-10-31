pub(crate) mod connected;
#[path = "reports.rs"]
mod reports;

use crate::model::Model;
use sc_craft_adapter::docking::{Panel, PanelContent};
use sc_render::ObjectKind;

fn singleline(text: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text).align(egui::Align2::LEFT_CENTER)
}

pub struct Panels<'a> {
    pub model: &'a mut Model,
    pub diagnostics: &'a [String],
    pub local: Option<&'a mut crate::session::Session>,
}

impl PanelContent<Panel> for Panels<'_> {
    fn logical_label(&self, panel: &Panel) -> String {
        if *panel != Panel::Canvas {
            return panel.label().into();
        }
        if let Some(local) = &self.local {
            local.checkpoint.file_name().map_or_else(
                || local.checkpoint.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
        } else if self.model.sample {
            "placed.scdb · sample".into()
        } else {
            "No checkpoint open".into()
        }
    }
    #[allow(
        clippy::too_many_lines,
        reason = "explicit routing keeps sample and connected content separate"
    )]
    fn body(&mut self, ui: &mut egui::Ui, panel: &Panel) {
        if let Some(local) = self.local.as_deref_mut() {
            connected::body(
                ui,
                *panel,
                local,
                self.model.tool,
                self.model.canvas_occlusion_width,
                self.diagnostics,
            );
            return;
        }
        if !self.model.sample {
            if *panel == Panel::Canvas {
                let rect = ui.available_rect_before_wrap();
                ui.painter().rect_filled(rect, 0.0, egui::Color32::BLACK);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Open a checkpoint from the File menu",
                    egui::FontId::proportional(15.0),
                    egui::Color32::LIGHT_GRAY,
                );
                ui.allocate_rect(rect, egui::Sense::hover());
            } else if *panel == Panel::Diagnostics {
                for diagnostic in self.diagnostics {
                    ui.label(diagnostic);
                }
            } else {
                ui.weak("No checkpoint open.");
            }
            return;
        }
        match panel {
            Panel::Canvas => {
                let rect = ui.available_rect_before_wrap();
                if self.model.fit_pending
                    || (!self.model.canvas_interacted
                        && self
                            .model
                            .last_canvas
                            .is_some_and(|old| old.size() != rect.size()))
                {
                    self.model.apply_fit(rect);
                }
                self.model.last_canvas = Some(rect);
                if ui.input(|input| {
                    input.pointer.any_down() || input.smooth_scroll_delta != egui::Vec2::ZERO
                }) && ui.rect_contains_pointer(rect)
                {
                    self.model.canvas_interacted = true;
                }
                let response = sc_render::draw_canvas_with_tool(
                    ui,
                    &self.model.fixture,
                    &mut self.model.viewport,
                    &self.model.selected_many,
                    &self.model.layers,
                    match self.model.tool {
                        crate::app::Tool::Select => sc_render::CanvasTool::Select,
                        crate::app::Tool::Pan => sc_render::CanvasTool::Pan,
                        crate::app::Tool::Zoom => sc_render::CanvasTool::Zoom,
                    },
                );
                self.model.pointer = response.pointer;
                if let Some(ids) = response.picked_many {
                    if let Err(error) = self.model.select_many(ids) {
                        self.model.output.push(error);
                    }
                    return;
                }
                if (response.picked.is_some() || response.clear_selection)
                    && let Err(error) = self.model.select(response.picked)
                {
                    self.model.output.push(error);
                }
            }
            Panel::TimingPaths => reports::paths(ui, self.model),
            Panel::PathInspector => reports::inspector(ui, self.model),
            Panel::SlackHistogram => reports::histogram(ui, self.model),
            Panel::Layers => layers(ui, self.model),
            Panel::Hierarchy => hierarchy(ui, self.model),
            Panel::Properties => properties(ui, self.model),
            Panel::Console => console(ui, self.model),
            Panel::History => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for item in &self.model.history {
                        ui.label(item);
                    }
                });
            }
            Panel::Diagnostics => {
                if self.diagnostics.is_empty() {
                    ui.label("No UI errors.");
                    ui.weak("No engine diagnostic stream attached.");
                } else {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for message in self.diagnostics {
                            ui.label(message);
                        }
                    });
                }
            }
            Panel::Metrics => {
                egui::Grid::new("fixture-metrics")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Source");
                        ui.label("Local illustrative fixture");
                        ui.end_row();
                        for (label, kind) in [
                            ("Macros", ObjectKind::Macro),
                            ("Selectable cells", ObjectKind::Cell),
                            ("Selectable ports", ObjectKind::Port),
                        ] {
                            ui.label(label);
                            ui.monospace(
                                self.model
                                    .fixture
                                    .objects()
                                    .iter()
                                    .filter(|o| o.kind == kind)
                                    .count()
                                    .to_string(),
                            );
                            ui.end_row();
                        }
                    });
            }
        }
    }
}

fn layer(ui: &mut egui::Ui, visible: &mut bool, label: &str, color: egui::Color32, outline: bool) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 24.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.checkbox(visible, "");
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
            ui.label(label);
        },
    );
}
fn all_layers(visible: bool) -> sc_render::LayerVisibility {
    sc_render::LayerVisibility {
        cells: visible,
        macros: visible,
        ports: visible,
        rows: visible,
        boundaries: visible,
        voltage_areas: visible,
        bounds: visible,
        regions: visible,
        hard_keepouts: visible,
        soft_keepouts: visible,
        partial_keepouts: visible,
        routing_blockages: visible,
        timing_path: visible,
        flylines: visible,
    }
}
#[allow(clippy::too_many_lines)] // Explicit visibility groups mirror the renderer roles.
fn layers(ui: &mut egui::Ui, model: &mut Model) {
    ui.horizontal(|ui| {
        ui.label("Display");
        ui.add_enabled_ui(false, |ui| {
            egui::ComboBox::from_id_salt("display-mode")
                .selected_text("None")
                .width(130.0)
                .show_ui(ui, |ui| {
                    ui.label("None");
                })
        })
        .response
        .on_disabled_hover_text("Quantitative overlays are unavailable for this sample");
    });
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Show all").clicked() {
                model.layers = all_layers(true);
            }
            if ui.small_button("Hide all").clicked() {
                model.layers = all_layers(false);
            }
        });
    });
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::CollapsingHeader::new("Placement")
            .default_open(true)
            .show(ui, |ui| {
                layer(
                    ui,
                    &mut model.layers.cells,
                    "Standard cells",
                    egui::Color32::from_rgb(210, 140, 240),
                    false,
                );
                layer(
                    ui,
                    &mut model.layers.macros,
                    "Macros",
                    egui::Color32::CYAN,
                    false,
                );
                layer(
                    ui,
                    &mut model.layers.ports,
                    "Pins and ports",
                    egui::Color32::CYAN,
                    false,
                );
            });
        egui::CollapsingHeader::new("Floorplan")
            .default_open(true)
            .show(ui, |ui| {
                layer(
                    ui,
                    &mut model.layers.boundaries,
                    "Die and core boundaries",
                    egui::Color32::from_gray(128),
                    true,
                );
                layer(
                    ui,
                    &mut model.layers.voltage_areas,
                    "Voltage areas",
                    egui::Color32::from_rgb(128, 0, 128),
                    true,
                );
                layer(
                    ui,
                    &mut model.layers.bounds,
                    "Placement bounds",
                    egui::Color32::YELLOW,
                    true,
                );
                layer(
                    ui,
                    &mut model.layers.regions,
                    "Floorplan regions",
                    egui::Color32::from_rgb(219, 144, 115),
                    true,
                );
                layer(
                    ui,
                    &mut model.layers.rows,
                    "Placement rows",
                    egui::Color32::from_rgb(136, 68, 68),
                    true,
                );
            });
        egui::CollapsingHeader::new("Constraints").show(ui, |ui| {
            layer(
                ui,
                &mut model.layers.hard_keepouts,
                "Hard keepouts",
                egui::Color32::YELLOW,
                false,
            );
            layer(
                ui,
                &mut model.layers.soft_keepouts,
                "Soft keepouts",
                egui::Color32::from_rgb(0, 128, 0),
                false,
            );
            layer(
                ui,
                &mut model.layers.partial_keepouts,
                "Partial keepouts",
                egui::Color32::WHITE,
                false,
            );
            layer(
                ui,
                &mut model.layers.routing_blockages,
                "Routing blockages",
                egui::Color32::from_rgb(255, 165, 0),
                true,
            );
        });
        egui::CollapsingHeader::new("Connections").show(ui, |ui| {
            layer(
                ui,
                &mut model.layers.timing_path,
                "Timing path",
                egui::Color32::YELLOW,
                true,
            );
            layer(
                ui,
                &mut model.layers.flylines,
                "Flylines",
                egui::Color32::WHITE,
                true,
            );
        });
        egui::CollapsingHeader::new("Metal layers")
            .default_open(true)
            .show(ui, |ui| {
                ui.weak("No routed geometry.");
                for name in ["M1", "M2", "M3"] {
                    ui.add_enabled_ui(false, |ui| {
                        let mut visible = false;
                        layer(ui, &mut visible, name, ui.visuals().weak_text_color(), true);
                    });
                }
            });
    });
}
fn hierarchy(ui: &mut egui::Ui, model: &mut Model) {
    ui.add_sized(
        [ui.available_width(), 28.0],
        singleline(&mut model.hierarchy_filter).hint_text("Filter hierarchy…"),
    );
    let filter = model.hierarchy_filter.to_lowercase();
    let mut picked = None;
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        hierarchy_branch(ui, model, "", &filter, &mut picked);
    });
    if let Some(id) = picked
        && let Err(error) = model.select(Some(id))
    {
        model.output.push(error);
    }
}

fn hierarchy_branch(
    ui: &mut egui::Ui,
    model: &Model,
    parent: &str,
    filter: &str,
    picked: &mut Option<sc_render::ObjectId>,
) {
    let prefix = if parent.is_empty() {
        String::new()
    } else {
        format!("{parent}/")
    };
    let branches: std::collections::BTreeSet<_> = model
        .fixture
        .objects()
        .iter()
        .filter(|object| object.parent.starts_with(&prefix))
        .filter_map(|object| object.parent.strip_prefix(&prefix))
        .filter_map(|tail| tail.split('/').next())
        .filter(|name| !name.is_empty())
        .collect();
    for name in branches {
        let path = format!("{prefix}{name}");
        let descendants: Vec<_> = model
            .fixture
            .objects()
            .iter()
            .filter(|object| {
                object.parent == path || object.parent.starts_with(&format!("{path}/"))
            })
            .collect();
        if !descendants.iter().any(|object| {
            format!("{}/{}", object.parent, object.name)
                .to_lowercase()
                .contains(filter)
        }) {
            continue;
        }
        egui::CollapsingHeader::new(
            egui::RichText::new(format!("{name}  {}", descendants.len())).monospace(),
        )
        .id_salt((&path, "hierarchy-branch"))
        .default_open(parent.is_empty() || !filter.is_empty())
        .show(ui, |ui| {
            hierarchy_branch(ui, model, &path, filter, picked);
        });
    }
    for object in model.fixture.objects().iter().filter(|object| {
        object.parent == parent
            && format!("{}/{}", object.parent, object.name)
                .to_lowercase()
                .contains(filter)
    }) {
        if ui
            .add_sized(
                [ui.available_width(), 24.0],
                egui::Button::selectable(
                    model.selected_many.contains(&object.id),
                    egui::RichText::new(&object.name).monospace(),
                ),
            )
            .on_hover_text(format!(
                "{}/{} · {}",
                object.parent, object.name, object.master
            ))
            .clicked()
        {
            *picked = Some(object.id);
        }
    }
}

fn property_fields(model: &Model) -> Vec<(String, String)> {
    if let Some(object) = model.selected.and_then(|id| model.fixture.object(id)) {
        return vec![
            ("Name".into(), format!("{}/{}", object.parent, object.name)),
            ("Master".into(), object.master.clone()),
            ("Object ID".into(), object.id.0.to_string()),
            ("Kind".into(), format!("{:?}", object.kind)),
            (
                "Location · µm".into(),
                format!("{:.3}, {:.3}", object.bounds.x, object.bounds.y),
            ),
            (
                "Size · µm".into(),
                format!("{:.3} × {:.3}", object.bounds.width, object.bounds.height),
            ),
            ("Status".into(), "Placed · sample".into()),
        ];
    }
    if model.detail_available
        && let Some(row) = model
            .report_row
            .and_then(|index| model.timing.rows.get(index))
    {
        return vec![
            ("Name".into(), row.point.into()),
            ("Kind".into(), format!("{:?}", row.kind)),
            ("Master".into(), row.cell.into()),
            ("Scenario".into(), model.scenario.clone()),
            (
                "Increment · ns".into(),
                crate::model::timing::ns(row.incr_ps, true),
            ),
            (
                "Path · ns".into(),
                crate::model::timing::ns(row.path_ps, false),
            ),
        ];
    }
    model
        .selected_endpoint
        .and_then(|index| model.endpoints.get(index))
        .map_or_else(Vec::new, |endpoint| {
            vec![
                ("Name".into(), endpoint.name.clone()),
                ("Startpoint".into(), endpoint.startpoint.clone()),
                ("Scenario".into(), model.scenario.clone()),
                (
                    "Slack · ns".into(),
                    crate::model::timing::ns(endpoint.slack_fs / 1000, false),
                ),
            ]
        })
}

fn properties(ui: &mut egui::Ui, model: &Model) {
    let filter_id = ui.unique_id().with("property-filter");
    let mut filter = ui.data_mut(|data| data.get_temp::<String>(filter_id).unwrap_or_default());
    ui.add_sized(
        [ui.available_width(), 28.0],
        singleline(&mut filter).hint_text("Filter properties…"),
    );
    ui.data_mut(|data| data.insert_temp(filter_id, filter.clone()));
    let fields = property_fields(model);
    egui::ScrollArea::vertical().show(ui, |ui| {
        if let Some((_, name)) = fields.first() {
            ui.label(egui::RichText::new(name).monospace());
        } else {
            ui.label("No object selected.");
        }
        ui.add_space(6.0);
        egui::Grid::new("object-properties")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                for (key, value) in fields.iter().skip(1).filter(|(key, value)| {
                    format!("{key} {value}")
                        .to_lowercase()
                        .contains(&filter.to_lowercase())
                }) {
                    ui.label(key);
                    ui.add(egui::Label::new(egui::RichText::new(value).monospace()).wrap());
                    ui.end_row();
                }
            });
        if ui
            .add_enabled(!fields.is_empty(), egui::Button::new("Copy"))
            .clicked()
        {
            ui.ctx().copy_text(
                fields
                    .iter()
                    .map(|(key, value)| format!("{key}: {value}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        ui.add_space(10.0);
        ui.separator();
        ui.strong("Selection");
        egui::Grid::new("selection-counts")
            .num_columns(2)
            .show(ui, |ui| {
                for (label, kind) in [("Instances", None), ("Ports", Some(ObjectKind::Port))] {
                    let count = model
                        .selected_many
                        .iter()
                        .filter_map(|id| model.fixture.object(*id))
                        .filter(|object| {
                            kind.map_or(object.kind != ObjectKind::Port, |kind| object.kind == kind)
                        })
                        .count();
                    ui.label(label);
                    ui.monospace(count.to_string());
                    ui.end_row();
                }
            });
    });
}

fn console(ui: &mut egui::Ui, model: &mut Model) {
    let output_height = (ui.available_height() - 34.0).max(0.0);
    egui::ScrollArea::vertical()
        .max_height(output_height)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            for line in &model.output {
                ui.monospace(line);
            }
        });
    ui.horizontal(|ui| {
        ui.monospace("sc >");
        let response = ui.add_sized(
            [ui.available_width() - 50.0, 26.0],
            singleline(&mut model.console).font(egui::TextStyle::Monospace),
        );
        let entered =
            response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if ui.button("Run").clicked() || entered {
            let input = std::mem::take(&mut model.console);
            if !input.trim().is_empty() {
                model.output.push(format!("sc > {input}"));
                if let Err(error) = model.command(&input) {
                    model.output.push(error);
                }
            }
            response.request_focus();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::property_fields;
    use crate::model::{Model, timing::Kind};
    #[test]
    fn empty_panels_never_paint_sample_content() {
        use sc_craft_adapter::docking::{Panel, PanelContent};
        fn texts(shape: &egui::Shape, labels: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => labels.push(text.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        texts(shape, labels);
                    }
                }
                _ => {}
            }
        }
        for panel in [
            Panel::TimingPaths,
            Panel::PathInspector,
            Panel::SlackHistogram,
            Panel::Metrics,
            Panel::Layers,
            Panel::Hierarchy,
            Panel::Properties,
            Panel::Console,
        ] {
            let ctx = egui::Context::default();
            let mut model = Model::default();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                super::Panels {
                    model: &mut model,
                    diagnostics: &[],
                    local: None,
                }
                .body(ui, &panel);
            });
            output.textures_delta.clear();
            let mut labels = Vec::new();
            for shape in output.shapes {
                texts(&shape.shape, &mut labels);
            }
            assert_eq!(
                labels,
                vec!["No checkpoint open."],
                "sample content entered {panel:?}"
            );
        }
    }

    #[test]
    fn singleline_text_and_placeholder_are_centered_at_panel_field_heights() {
        for height in [24.0, 26.0, 28.0] {
            for text in ["", "Filter hierarchy"] {
                let ctx = egui::Context::default();
                let mut text = text.to_owned();
                let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                        let output = super::singleline(&mut text)
                            .hint_text("Filter hierarchy")
                            .min_size(egui::vec2(240.0, height))
                            .show(ui);
                        let text_center = output.galley_pos.y + output.galley.size().y / 2.0;
                        let field_center = output.response.response.rect.center().y;
                        assert!(
                            (text_center - field_center).abs() <= 0.5,
                            "field height {height}: text center {text_center}, field center {field_center}"
                        );
                });
                frame.textures_delta.clear();
            }
        }
    }

    #[test]
    fn properties_follow_the_probed_net_instead_of_the_endpoint() {
        let mut model = Model::sample();
        let index = model
            .timing
            .rows
            .iter()
            .position(|row| row.kind == Kind::Net)
            .expect("sample net");
        let name = model.timing.rows[index].point;
        model.probe_row(index);
        let fields = property_fields(&model);
        assert_eq!(fields[0], ("Name".into(), name.into()));
        assert!(
            fields
                .iter()
                .any(|(key, value)| key == "Kind" && value == "Net")
        );
        assert!(fields.iter().any(|(key, _)| key == "Increment · ns"));
        assert!(!fields.iter().any(|(key, _)| key == "Startpoint"));
    }

    #[test]
    fn placement_properties_expose_actual_geometry_without_invented_library_facts() {
        let model = Model::sample();
        let fields = property_fields(&model);
        assert!(fields.iter().any(|(key, _)| key == "Location · µm"));
        assert!(
            fields
                .iter()
                .any(|(key, value)| key == "Master" && value == "DFFHQX1")
        );
        assert!(
            !fields
                .iter()
                .any(|(key, _)| key == "Fanout" || key == "Input cap.")
        );
    }
}
