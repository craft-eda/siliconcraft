//! Local inspection in the incumbent native panels.
mod console;
mod history;
pub(crate) mod metrics;
pub(crate) mod observations;
use crate::{inspection::Browse, session::Session};
use sc_craft_adapter::docking::Panel;
use sc_view::{
    ObjectRef,
    request::LayerKind,
    response::{
        EndpointGeometry, JoinedNet, LayerUnavailable, NetEndpoint, ObjectGeometry, ObjectPath,
        Property, PropertyMaster,
    },
};
#[cfg(test)]
mod tests;

pub(super) fn body(
    ui: &mut egui::Ui,
    panel: Panel,
    session: &mut Session,
    tool: crate::app::Tool,
    occlusion: f32,
    diagnostics: &[String],
) {
    match panel {
        Panel::Canvas => canvas(ui, session, tool, occlusion),
        Panel::Layers => {
            egui::ScrollArea::vertical().show(ui, |ui| layers(ui, session));
        }
        Panel::Hierarchy => hierarchy(ui, session),
        Panel::Properties => properties(ui, session),
        Panel::Diagnostics => {
            egui::ScrollArea::vertical().show(ui, |ui| {
                observations::diagnostics(ui, &session.events);
                ui.separator();
                for message in diagnostics.iter().chain(&session.diagnostics) {
                    ui.label(message);
                }
                for layer in LayerKind::ALL {
                    if let Some(unavailable) = layer_unavailable(session, layer) {
                        ui.label(format!(
                            "{:?}: {}{}",
                            unavailable.layer,
                            unavailable.reason,
                            if unavailable.partial {
                                " (partial)"
                            } else {
                                ""
                            }
                        ));
                    }
                }
            });
        }
        Panel::History => {
            history::body(ui, session);
        }
        Panel::Console => {
            console::body(ui, session);
        }
        Panel::Metrics => {
            metrics::body(ui, session);
        }
        Panel::TimingPaths | Panel::SlackHistogram | Panel::PathInspector => {
            ui.weak("Timing is unavailable for this checkpoint view.");
        }
    }
}
fn layer_unavailable(session: &Session, layer: LayerKind) -> Option<&LayerUnavailable> {
    if let Some(cover) = &session.cover {
        return cover
            .regions()
            .iter()
            .filter(|region| region.layer == layer)
            .find_map(|region| {
                region
                    .scene
                    .metadata()
                    .data
                    .unavailable_layers
                    .iter()
                    .find(|item| item.layer == layer)
            });
    }
    session.scene.as_ref().and_then(|scene| {
        scene
            .metadata()
            .data
            .unavailable_layers
            .iter()
            .find(|item| item.layer == layer)
    })
}
fn canvas(ui: &mut egui::Ui, session: &mut Session, tool: crate::app::Tool, occlusion: f32) {
    let screen = ui.available_rect_before_wrap();
    session.canvas = Some(screen);
    session.canvas_layer = Some(ui.layer_id());
    if session.fit_pending {
        let fit_screen = egui::Rect::from_min_max(
            screen.min,
            egui::pos2(
                (screen.right() - occlusion).max(screen.left() + 80.0),
                screen.bottom(),
            ),
        );
        if let Some(target) = session.fit_target.take().or(session.die) {
            session.viewport.fit(target, fit_screen);
        }
        session.fit_pending = false;
    }
    let Some(scene) = &session.scene else {
        ui.weak(&session.status);
        return;
    };
    let canvas_tool = match tool {
        crate::app::Tool::Select => sc_render::CanvasTool::Select,
        crate::app::Tool::Pan => sc_render::CanvasTool::Pan,
        crate::app::Tool::Zoom => sc_render::CanvasTool::Zoom,
    };
    let response = if let Some(cover) = &session.cover {
        sc_render::draw_scene_cover_with_overlay(
            ui,
            cover,
            &mut session.viewport,
            &session.inspection.selected,
            &session.visibility,
            canvas_tool,
            session.inspection.overlay(),
        )
    } else {
        sc_render::draw_scene_with_overlay(
            ui,
            scene,
            &mut session.viewport,
            &session.inspection.selected,
            &session.visibility,
            canvas_tool,
            session.inspection.overlay(),
        )
    };
    session.pointer = response.pointer;
    if let Some(message) = session.design_fit_message() {
        ui.painter().with_clip_rect(screen).text(
            screen.left_top() + egui::vec2(10.0, 10.0),
            egui::Align2::LEFT_TOP,
            message,
            egui::FontId::proportional(12.0),
            egui::Color32::LIGHT_GRAY,
        );
    }
    if session.inspection_available() {
        if let Some(objects) = response.picked_many {
            session.select(objects);
        } else if response.picked.is_some() || response.clear_selection {
            session.select(response.picked.into_iter().collect());
        }
        session.request_view(session.viewport.visible_bounds(screen));
    }
}
fn layers(ui: &mut egui::Ui, session: &mut Session) {
    category_layers(ui, session);
    technology_layers(ui, session);
    session.refresh_visible_layers();
    ui.separator();
    ui.weak("Timing overlays and quantitative density are unavailable.");
    if session.visibility.any_hidden_technology() {
        ui.weak("Endpoint highlights without a known technology layer are hidden.");
    }
    if session.geometry_incomplete() {
        ui.label(
            "Some geometry is omitted at this view. Zooming in or hiding other categories can reveal it.",
        );
    }
}
fn category_layers(ui: &mut egui::Ui, session: &mut Session) {
    ui.label("Display");
    ui.weak("Source geometry · DBU");
    super::layer(
        ui,
        &mut session.visibility.port_pins,
        "Port pins",
        egui::Color32::CYAN,
        false,
    );
    super::layer(
        ui,
        &mut session.visibility.cell_pins,
        "Cell pins",
        egui::Color32::CYAN,
        false,
    );
    if let Some(unavailable) = layer_unavailable(session, LayerKind::Pins) {
        ui.small(if unavailable.partial {
            "Pins partial"
        } else {
            "Pins unavailable"
        })
        .on_hover_text(&unavailable.reason);
    }
    for (layer, label, color, outline) in [
        (
            LayerKind::Instances,
            "Instances",
            egui::Color32::from_rgb(210, 140, 240),
            false,
        ),
        (LayerKind::Die, "Die boundary", egui::Color32::GRAY, true),
        (LayerKind::Core, "Core boundary", egui::Color32::GRAY, true),
        (
            LayerKind::Rows,
            "Placement rows",
            egui::Color32::from_rgb(136, 68, 68),
            true,
        ),
        (
            LayerKind::Blockages,
            "Blockages",
            egui::Color32::YELLOW,
            true,
        ),
        (LayerKind::Routes, "Routes", egui::Color32::CYAN, false),
        (LayerKind::Vias, "Vias", egui::Color32::CYAN, false),
        (
            LayerKind::PowerPins,
            "Power pins",
            egui::Color32::CYAN,
            false,
        ),
        (
            LayerKind::CellObstructions,
            "Cell obstructions",
            egui::Color32::CYAN,
            false,
        ),
        (
            LayerKind::Labels,
            "Instance labels",
            egui::Color32::LIGHT_GRAY,
            false,
        ),
        (
            LayerKind::LogicalConnections,
            "Logical connections",
            egui::Color32::WHITE,
            false,
        ),
    ] {
        let mut visible = session.visibility.show(layer);
        super::layer(ui, &mut visible, label, color, outline);
        if layer == LayerKind::CellObstructions {
            ui.small("Details")
                .on_hover_text("Library routing obstructions; not full internal cell layout.");
        }
        session.visibility.set(layer, visible);
        if let Some(unavailable) = layer_unavailable(session, layer) {
            ui.small(if unavailable.partial {
                "Partial"
            } else {
                "Unavailable"
            })
            .on_hover_text(&unavailable.reason);
        }
    }
}
fn technology_layers(ui: &mut egui::Ui, session: &mut Session) {
    ui.separator();
    ui.label("Technology layers");
    let scene = session.scene.as_ref().or_else(|| {
        session
            .cover
            .as_ref()
            .and_then(|cover| cover.regions().first().map(|region| &region.scene))
    });
    if let Some(scene) = scene {
        if session.visibility.technology_scope() == Some(scene.key()) {
            for technology in &scene.metadata().data.technology_layers {
                let mut visible = session.visibility.show_technology(technology.id);
                let before = visible;
                super::layer(
                    ui,
                    &mut visible,
                    &technology.name,
                    sc_render::technology_color(technology.id),
                    false,
                );
                if visible != before && !session.visibility.set_technology(technology.id, visible) {
                    ui.weak("Layer control unavailable.");
                }
            }
        } else {
            ui.weak("Layer controls unavailable.");
        }
    }
}

fn hierarchy(ui: &mut egui::Ui, session: &mut Session) {
    let mut browse = None;
    ui.add_sized(
        [ui.available_width(), 28.0],
        super::singleline(&mut session.inspection.filter).hint_text("Search names…"),
    );
    ui.horizontal(|ui| {
        if ui
            .add_enabled(session.inspection_available(), egui::Button::new("Search"))
            .clicked()
        {
            browse = Some(Browse::Search(session.inspection.filter.clone()));
        }
        if ui
            .add_enabled(
                session.inspection_available(),
                egui::Button::new("Top hierarchy"),
            )
            .clicked()
        {
            browse = Some(Browse::Hierarchy(None));
        }
    });
    let mut selected = None;
    let mut next = None;
    egui::ScrollArea::vertical().show(ui, |ui| {
        if let Some(page) = &session.inspection.rows {
            for row in &page.data {
                ui.horizontal(|ui| {
                    let reference = ObjectRef {
                        key: page.key,
                        object: row.object,
                    };
                    let response = ui.add_enabled(
                        session.inspection_available(),
                        egui::Button::selectable(
                            session.inspection.selected.contains(&reference),
                            egui::RichText::new(&row.name).monospace(),
                        ),
                    );
                    let response = response.on_hover_text(match &row.path {
                        ObjectPath::Available { path } => path.clone(),
                        ObjectPath::Unavailable { reason } => {
                            format!("Path unavailable: {reason:?}")
                        }
                    });
                    if response.clicked() {
                        selected = Some(reference);
                    }
                    if matches!(
                        row.object.kind,
                        sc_view::ObjectKind::Module | sc_view::ObjectKind::Instance
                    ) && ui
                        .add_enabled(
                            session.inspection_available(),
                            egui::Button::new("Children").small(),
                        )
                        .clicked()
                    {
                        browse = Some(Browse::Hierarchy(Some(row.object)));
                    }
                });
                if let ObjectGeometry::Unavailable { reason } = row.geometry {
                    ui.weak(format!("Geometry unavailable: {reason:?}"));
                }
            }
            if page.data.is_empty() {
                ui.weak("No matching objects.");
            }
            if page.truncated {
                ui.weak("Partial page.");
            }
            if page.next.is_some()
                && ui
                    .add_enabled(
                        session.inspection_available(),
                        egui::Button::new("Next page"),
                    )
                    .clicked()
            {
                next.clone_from(&page.next);
            }
        } else {
            ui.weak("Loading objects…");
        }
        if let Some(error) = &session.inspection.error {
            ui.label(error);
        }
    });
    if let Some(browse) = browse {
        session.browse(browse);
    }
    if let Some(object) = selected {
        session.select(vec![object]);
    }
    if next.is_some() {
        session.inspection.cursor = next;
        session.inspection.need_rows = true;
    }
}
fn fields(property: &Property) -> (String, String) {
    match property {
        Property::Name(name) => ("Name".into(), name.clone()),
        Property::Master(
            PropertyMaster::Module { name, .. } | PropertyMaster::LibraryCell { name, .. },
        ) => ("Master".into(), name.clone()),
        Property::Location { x, y } => ("Location · DBU".into(), format!("{x}, {y}")),
        Property::Orientation(orientation) => (
            "Orientation".into(),
            format!("{orientation:?}").to_uppercase(),
        ),
        Property::Status(status) => ("Status".into(), format!("{status:?}")),
    }
}
fn properties(ui: &mut egui::Ui, session: &mut Session) {
    let mut fit = false;
    let mut next = None;
    egui::ScrollArea::vertical().show(ui, |ui| {
        if let Some(selected) = session.inspection.selected.first() {
            ui.monospace(format!(
                "{:?} {}",
                selected.object.kind, selected.object.raw
            ));
        } else {
            ui.label("No object selected.");
            return;
        }
        if session
            .inspection
            .selected
            .first()
            .is_some_and(|object| object.object.kind == sc_view::ObjectKind::Net)
        {
            net_properties(ui, session);
            return;
        }
        if let Some(page) = &session.inspection.properties {
            egui::Grid::new("source-properties")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    for property in &page.data.properties {
                        let (name, value) = fields(property);
                        ui.label(name);
                        ui.monospace(value);
                        ui.end_row();
                    }
                });
            if page.truncated {
                ui.weak("Partial property page.");
            }
            if page.next.is_some()
                && ui
                    .add_enabled(
                        session.inspection_available(),
                        egui::Button::new("Next properties"),
                    )
                    .clicked()
            {
                next.clone_from(&page.next);
            }
        } else if let Some(error) = &session.inspection.error {
            ui.label(error);
        } else if session
            .inspection
            .selected
            .first()
            .is_some_and(|object| object.object.kind != sc_view::ObjectKind::Instance)
        {
            ui.weak("Additional properties are unavailable for this object kind.");
        } else {
            ui.weak("Loading properties…");
        }
        ui.separator();
        if ui
            .add_enabled(
                session.inspection.full_bounds.is_some() && session.inspection_available(),
                egui::Button::new("Fit selected"),
            )
            .clicked()
        {
            fit = true;
        }
        geometry_status(ui, &session.inspection);
        if let Some(bounds) = session.inspection.full_bounds {
            ui.monospace(format!(
                "Bounds · DBU\n{}, {}\n{}, {}",
                bounds[0], bounds[1], bounds[2], bounds[3]
            ));
        }
        let count = session.inspection.selected.len();
        ui.label(if count == 1 {
            "1 object selected".into()
        } else {
            format!("{count} objects selected")
        });
    });
    if fit {
        session.fit_selected();
    }
    if next.is_some() {
        session.inspection.property_cursor = next;
        session.inspection.need_properties = true;
    }
}

fn geometry_status(ui: &mut egui::Ui, inspection: &crate::inspection::Inspection) {
    if inspection.full_bounds.is_some() {
        return;
    }
    if let Some(sc_view::response::ObjectGeometry::Unavailable { reason }) =
        inspection.selected_geometry()
    {
        ui.weak(format!("Full geometry unavailable: {reason:?}"));
    } else if inspection.need_properties || inspection.property_request.is_some() {
        ui.weak("Loading full geometry…");
    } else {
        ui.weak("Full geometry unavailable.");
    }
}
fn net_properties(ui: &mut egui::Ui, session: &mut Session) {
    ui.label("Net endpoints");
    ui.weak("Direction and driver role are unavailable in this view.");
    let mut visible = session.visibility.show(LayerKind::LogicalConnections);
    ui.checkbox(&mut visible, "Logical connections");
    session
        .visibility
        .set(LayerKind::LogicalConnections, visible);
    session.refresh_visible_layers();
    let mut selected = None;
    let mut next = false;
    if let Some(page) = &session.inspection.net {
        match page.data.joined {
            JoinedNet::Available { net } => {
                ui.weak(format!(
                    "Joined net {} · raw net {}",
                    net.raw, page.data.net.raw
                ));
            }
            JoinedNet::Unavailable { reason } => {
                ui.weak(format!(
                    "Raw net {} · joining unavailable: {reason:?}",
                    page.data.net.raw
                ));
            }
        }
        ui.label(format!(
            "{} of {} endpoints on this page",
            page.data.endpoints.len(),
            page.data.total_endpoints
        ));
        ui.weak(format!(
            "Omitted endpoints: {} · omitted connections: {} · unavailable geometry: {}",
            page.data.omitted_endpoints,
            page.data.omitted_connections,
            page.data.unavailable_geometry
        ));
        if page.truncated {
            ui.weak("Partial / truncated net page.");
        }
        for endpoint in &page.data.endpoints {
            let reference = ObjectRef {
                key: page.key,
                object: endpoint.object,
            };
            let name = endpoint.bit.map_or_else(
                || endpoint.name.clone(),
                |bit| format!("{}[{bit}]", endpoint.name),
            );
            if ui
                .add_enabled(
                    session.inspection_available(),
                    egui::Button::selectable(
                        session.inspection.selected.contains(&reference),
                        name,
                    ),
                )
                .clicked()
            {
                selected = Some(reference);
            }
            endpoint_details(ui, endpoint);
            ui.add_space(6.0);
        }
        if page.next.is_some()
            && ui
                .add_enabled(
                    session.inspection_available(),
                    egui::Button::new("Next net page"),
                )
                .clicked()
        {
            next = true;
        }
    } else if let Some(error) = &session.inspection.error {
        ui.label(error);
    } else {
        ui.weak("Loading net endpoints…");
    }
    if let Some(object) = selected {
        session.select(vec![object]);
    }
    if next {
        session.inspection.next_net_page();
    }
}

fn endpoint_details(ui: &mut egui::Ui, endpoint: &NetEndpoint) {
    ui.monospace(format!(
        "{:?} {} · owner {:?} {} · raw net {}",
        endpoint.object.kind,
        endpoint.object.raw,
        endpoint.owner.kind,
        endpoint.owner.raw,
        endpoint.net.raw
    ));
    match endpoint.geometry {
        EndpointGeometry::Available {
            source,
            bounds,
            anchor,
            ..
        } => {
            ui.weak(format!(
                "Source {:?} {} · bounds {bounds:?} · anchor {anchor:?} DBU",
                source.kind, source.raw
            ));
        }
        EndpointGeometry::Unavailable { reason } => {
            ui.weak(format!("Geometry unavailable: {reason:?}"));
        }
    }
}
