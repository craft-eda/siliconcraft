//! Source-backed native acceptance, driven only by real session queries.
use sc_view::{
    ObjectKind, ObjectRef,
    request::LayerKind,
    response::{
        EndpointGeometry, JoinedNet, Property, PropertyMaster, PropertyOrientation, PropertyStatus,
    },
};
use std::collections::BTreeSet;

/// Check failed-open preservation, replacement identities and owned server shutdown.
#[derive(Default)]
pub struct LocalProbe {
    probe: Probe,
    phase: u8,
    previous: Option<ObjectRef>,
    checkpoint: Option<std::path::PathBuf>,
    retired: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    metadata: Option<serde_json::Value>,
}
impl LocalProbe {
    pub fn new(capture_net: bool) -> Self {
        Self {
            probe: Probe {
                capture_net,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    pub fn poll(
        &mut self,
        app: &mut sc_ui::Workstation,
    ) -> Result<Option<serde_json::Value>, String> {
        if self.phase == 1 {
            if let Some(error) = app.local_error() {
                require(
                    error.contains("DB0101") && error.contains("missing-checkpoint"),
                    "failed open must retain the original checkpoint code and path",
                )?;
                let local = app
                    .local_for_review()
                    .ok_or("Failed open discarded the prior design")?;
                require(
                    local.ready() && local.inspection.selected.first() == self.previous.as_ref(),
                    "failed open must retain the coherent selected design",
                )?;
                require(
                    super::coverage::key(local) == self.previous.map(|o| o.key),
                    "failed open changed displayed identity",
                )?;
                local.disconnect();
                require(
                    local.disconnected
                        && super::coverage::key(local) == self.previous.map(|o| o.key),
                    "disconnect must retain explicit stale geometry",
                )?;
                app.open_checkpoint(
                    self.checkpoint
                        .clone()
                        .ok_or("Missing acceptance checkpoint")?,
                );
                self.phase = 2;
            }
            return Ok(None);
        }
        if let Some(error) = app.local_error() {
            return Err(error.to_owned());
        }
        let Some(local) = app.local_for_review() else {
            return Ok(None);
        };
        if self.phase != 2 && local.disconnected {
            return Err(local.status.clone());
        }
        if self.phase == 2 {
            if super::coverage::key(local) == self.previous.map(|o| o.key) {
                return Ok(None);
            }
            require(
                local.inspection.selected.is_empty(),
                "replacement session retained old selection",
            )?;
            local.select(self.previous.into_iter().collect());
            require(
                local.inspection.selected.is_empty(),
                "old full ObjectRef populated replacement session",
            )?;
            self.probe = Probe {
                capture_net: self.probe.capture_net,
                ..Default::default()
            };
            self.phase = 3;
        }
        if self.phase == 4 {
            return Ok(self.metadata.clone());
        }
        let Some(mut metadata) = self.probe.poll(local)? else {
            return Ok(None);
        };
        if self.phase == 0 {
            self.previous = local.inspection.selected.first().copied();
            self.checkpoint = Some(local.checkpoint.clone());
            self.retired = Some(local.shutdown_observer());
            let invalid = local.checkpoint.with_extension("missing-checkpoint");
            app.open_checkpoint(invalid);
            self.phase = 1;
            return Ok(None);
        }
        if !self
            .retired
            .as_ref()
            .is_some_and(|done| done.load(std::sync::atomic::Ordering::Acquire))
        {
            return Ok(None);
        }
        metadata["lifecycle"] = serde_json::json!({"failed_open_code":"DB0101","previous_selection":self.previous,"reopened_view":super::coverage::key(local),"old_reference_rejected":true,"disconnect_retained_stale_scene":true,"previous_server_reaped":true});
        self.metadata = Some(metadata);
        self.phase = 4;
        Ok(self.metadata.clone())
    }
}

#[derive(Default)]
pub struct Probe {
    phase: u8,
    metadata: Option<serde_json::Value>,
    f0: Option<serde_json::Value>,
    capture_net: bool,
}
fn require(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(format!("Local source acceptance failed: {message}"))
    }
}
pub(super) fn verify_instance(
    page: &sc_view::response::PropertyPage,
    flop: bool,
) -> Result<(), String> {
    let (name, y, orientation, master) = if flop {
        (
            "f0",
            2720,
            PropertyOrientation::Fs,
            "sky130_fd_sc_hd__dfxtp_1",
        )
    } else {
        ("b0", 0, PropertyOrientation::N, "sky130_fd_sc_hd__buf_1")
    };
    require(
        page.properties.contains(&Property::Name(name.into())),
        "name",
    )?;
    require(
        page.properties.contains(&Property::Location { x: 460, y }),
        "source location",
    )?;
    require(
        page.properties
            .contains(&Property::Orientation(orientation)),
        "source orientation",
    )?;
    require(
        page.properties
            .contains(&Property::Status(PropertyStatus::Placed)),
        "source placement status",
    )?;
    require(
        page.properties.iter().any(
            |p| matches!(p,Property::Master(PropertyMaster::LibraryCell {name,..}) if name==master),
        ),
        "source master",
    )
}
impl Probe {
    #[allow(
        clippy::too_many_lines,
        clippy::float_cmp,
        reason = "one source acceptance sequence compares exactly representable integer DBU values"
    )]
    pub fn poll(
        &mut self,
        session: &mut sc_ui::Session,
    ) -> Result<Option<serde_json::Value>, String> {
        if session.disconnected {
            return Err(session.status.clone());
        }
        if !session.ready() {
            return Ok(None);
        }
        match self.phase {
            0 => {
                let die = session.die.ok_or("Source die unavailable")?;
                require(
                    [die.x, die.y, die.x + die.width, die.y + die.height]
                        == [0.0, 0.0, 29900.0, 10880.0],
                    "die bounds",
                )?;
                if !session.review_view_settled() {
                    return Ok(None);
                }
                let records = super::coverage::records(session);
                let label_count = records
                    .iter()
                    .filter(|r| r.layer == LayerKind::Labels)
                    .count();
                require(
                    label_count == 20,
                    &format!(
                        "expected 20 real instance labels, received {label_count}; metadata {:?}",
                        super::coverage::evidence(session)
                    ),
                )?;
                require(
                    session.visibility.show(LayerKind::Labels),
                    "ordinary instance label visibility must remain enabled",
                )?;
                for (kind, count) in [
                    (ObjectKind::Row, 4),
                    (ObjectKind::Instance, 20),
                    (ObjectKind::IoPin, 10),
                ] {
                    let objects: BTreeSet<_> = records
                        .iter()
                        .filter_map(|r| r.object)
                        .filter(|id| id.kind == kind)
                        .collect();
                    require(
                        objects.len() == count,
                        &format!("{kind:?}: expected {count}, received {}", objects.len()),
                    )?;
                }
                require(
                    session.review_cover().map_or_else(
                        || {
                            session.scene.as_ref().is_some_and(|scene| {
                                scene
                                    .metadata()
                                    .data
                                    .unavailable_layers
                                    .iter()
                                    .any(|u| u.layer == LayerKind::Core && !u.partial)
                            })
                        },
                        |cover| {
                            cover.regions().iter().any(|region| {
                                region
                                    .scene
                                    .metadata()
                                    .data
                                    .unavailable_layers
                                    .iter()
                                    .any(|u| u.layer == LayerKind::Core && !u.partial)
                            })
                        },
                    ),
                    "core must be explicitly unavailable",
                )?;
                session.browse(sc_ui::Browse::Search("f0".into()));
                self.phase = 1;
            }
            1 | 3 => {
                let expected = if self.phase == 1 { "f0" } else { "b0" };
                let Some(rows) = &session.inspection.rows else {
                    return Ok(None);
                };
                let object = rows
                    .data
                    .iter()
                    .find(|r| r.name == expected && r.object.kind == ObjectKind::Instance)
                    .ok_or_else(|| format!("Search did not return {expected}"))?;
                session.select(vec![ObjectRef {
                    key: rows.key,
                    object: object.object,
                }]);
                self.phase += 1;
            }
            2 | 4 => {
                let Some(properties) = &session.inspection.properties else {
                    return Ok(None);
                };
                verify_instance(&properties.data, self.phase == 2)?;
                let reference = *session
                    .inspection
                    .selected
                    .first()
                    .ok_or("Selection is empty")?;
                require(
                    reference.key == properties.key && reference.object == properties.data.object,
                    "property identity must equal selection",
                )?;
                let bounds = session
                    .inspection
                    .full_bounds
                    .ok_or("Source full bounds unavailable")?;
                let expected_bounds = if self.phase == 2 {
                    [460, 2720, 7820, 5440]
                } else {
                    [460, 0, 1840, 2720]
                };
                require(bounds == expected_bounds, "source projected bounds")?;
                let metadata = serde_json::json!({"selection":reference,"properties":&**properties,"bounds":bounds});
                if self.phase == 2 {
                    self.f0 = Some(metadata);
                    session.browse(sc_ui::Browse::Search("b0".into()));
                    self.phase = 3;
                } else {
                    if !session.review_view_settled() {
                        return Ok(None);
                    }
                    let records = super::coverage::records(session);
                    require(
                        records.iter().any(|r| {
                            r.object == Some(reference.object)
                                && r.layer == LayerKind::Instances
                                && r.coordinates == bounds
                        }),
                        "scene geometry must match searched property object",
                    )?;
                    let mut visibility = sc_render::SceneVisibility::default();
                    for layer in [
                        LayerKind::Die,
                        LayerKind::Core,
                        LayerKind::Rows,
                        LayerKind::Pins,
                        LayerKind::Blockages,
                        LayerKind::LogicalConnections,
                        LayerKind::Labels,
                        LayerKind::Density,
                    ] {
                        visibility.set(layer, false);
                    }
                    let point = [1150.0, 1360.0];
                    require(
                        super::coverage::pick(session, point, 0.0, &visibility) == Some(reference),
                        "real canvas pick linkage",
                    )?;
                    require(
                        super::coverage::pick_many(
                            session,
                            sc_render::Rect {
                                x: 460.0,
                                y: 0.0,
                                width: 1380.0,
                                height: 2720.0,
                            },
                            &visibility,
                        ) == vec![reference],
                        "real marquee linkage",
                    )?;
                    visibility.set(LayerKind::Instances, false);
                    require(
                        super::coverage::pick(session, point, 0.0, &visibility).is_none(),
                        "hidden instances must not pick",
                    )?;
                    let canvas = session.canvas.ok_or("Native canvas unavailable")?;
                    let original = session.viewport;
                    session.viewport.pan(egui::vec2(37.0, -19.0));
                    session.viewport.zoom_at(1.7, canvas.center());
                    let screen = session.viewport.world_to_screen(point);
                    let back = session.viewport.screen_to_world(screen);
                    require(
                        (back[0] - point[0]).abs() < 0.01 && (back[1] - point[1]).abs() < 0.01,
                        "pan/zoom source coordinate roundtrip",
                    )?;
                    session.viewport = original;
                    self.metadata = Some(
                        serde_json::json!({"mode":"local-checkpoint","die":[0,0,29900,10880],"rows":4,"instances":20,"io_pins":10,"b0":metadata,"f0":self.f0,"verified":["search","properties","source identities","pick","marquee","hidden layer","pan","zoom"]}),
                    );
                    session.browse(sc_ui::Browse::Search("clk".into()));
                    self.phase = 5;
                }
            }
            5 => {
                let Some(rows) = &session.inspection.rows else {
                    return Ok(None);
                };
                let net = rows
                    .data
                    .iter()
                    .find(|row| row.name == "clk" && row.object.kind == ObjectKind::Net)
                    .ok_or("Search did not return real clk net")?;
                session.select(vec![ObjectRef {
                    key: rows.key,
                    object: net.object,
                }]);
                self.phase = 6;
            }
            6 => {
                let Some(page) = &session.inspection.net else {
                    return Ok(None);
                };
                let reference = ObjectRef {
                    key: page.key,
                    object: page.data.net,
                };
                require(
                    session.inspection.selected == [reference],
                    "net page identity must equal searched selection",
                )?;
                require(
                    matches!(page.data.joined,JoinedNet::Available {net} if net==reference.object),
                    "clk joined identity",
                )?;
                require(
                    page.data.total_endpoints == 5
                        && page.data.endpoints.len() == 5
                        && page.data.omitted_endpoints == 0
                        && page.data.omitted_connections == 0
                        && page.data.unavailable_geometry == 0
                        && !page.truncated
                        && page.next.is_none(),
                    "clk complete bounded page and exact omissions",
                )?;
                require(
                    page.data
                        .endpoints
                        .iter()
                        .filter(|e| {
                            e.name == "CLK" && e.object.kind == ObjectKind::Pin && e.bit.is_none()
                        })
                        .count()
                        == 4,
                    "four real flop CLK pins",
                )?;
                require(
                    page.data
                        .endpoints
                        .iter()
                        .filter(|e| {
                            e.name == "clk" && e.object.kind == ObjectKind::Port && e.bit.is_none()
                        })
                        .count()
                        == 1,
                    "one real top clk port",
                )?;
                let mut bounds = page
                    .data
                    .endpoints
                    .iter()
                    .filter_map(|e| match e.geometry {
                        EndpointGeometry::Available { bounds, anchor, .. }
                            if anchor == [bounds[0], bounds[1]] =>
                        {
                            Some(bounds)
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                bounds.sort_unstable();
                require(
                    bounds
                        == [
                            [160, 0, 300, 140],
                            [550, 3815, 900, 4465],
                            [550, 6415, 900, 7065],
                            [8370, 3815, 8720, 4465],
                            [8370, 6415, 8720, 7065],
                        ],
                    "LEF CLK shapes transformed by source DEF N/FS locations and physical clk I/O",
                )?;
                require(
                    page.data.connections.len() == 4,
                    "clk four page-local logical connections",
                )?;
                for connection in &page.data.connections {
                    let anchor = |object| {
                        page.data
                            .endpoints
                            .iter()
                            .find(|e| e.object == object)
                            .and_then(|e| match e.geometry {
                                EndpointGeometry::Available { anchor, .. } => Some(anchor),
                                EndpointGeometry::Unavailable { .. } => None,
                            })
                    };
                    let from =
                        anchor(connection.from).ok_or("Connection source endpoint missing")?;
                    let to = anchor(connection.to).ok_or("Connection target endpoint missing")?;
                    require(
                        connection.coordinates == [from[0], from[1], to[0], to[1]],
                        "logical connection uses actual returned anchors",
                    )?;
                }
                let endpoint = page
                    .data
                    .endpoints
                    .first()
                    .ok_or("Missing first CLK endpoint")?;
                let selected = ObjectRef {
                    key: page.key,
                    object: endpoint.object,
                };
                let EndpointGeometry::Available { bounds, source, .. } = endpoint.geometry else {
                    return Err("First CLK geometry unavailable".into());
                };
                require(
                    super::coverage::records(session)
                        .iter()
                        .any(|r| r.object == Some(source) && r.coordinates == bounds),
                    "actual tile agrees with net endpoint geometry source",
                )?;
                let overlay = session.inspection.overlay().ok_or("No net overlay")?;
                let point = [
                    f64::midpoint(f64::from(bounds[0]), f64::from(bounds[2])),
                    f64::midpoint(f64::from(bounds[1]), f64::from(bounds[3])),
                ];
                session.visibility.set(LayerKind::LogicalConnections, true);
                require(
                    overlay.pick(point, 0.0, &session.visibility) == Some(selected),
                    "canvas net endpoint full identity",
                )?;
                session.visibility.set(LayerKind::LogicalConnections, false);
                require(
                    overlay.pick(point, 0.0, &session.visibility).is_none(),
                    "hidden net overlay cannot pick",
                )?;
                session.visibility.set(LayerKind::LogicalConnections, true);
                let page_metadata = serde_json::to_value(&**page).map_err(|e| e.to_string())?;
                session.select(vec![selected]);
                require(
                    session.inspection.net.is_none()
                        && session.inspection.full_bounds == Some(bounds),
                    "endpoint selection clears net page and retains exact selected bounds",
                )?;
                require(
                    matches!(session.inspection.overlay(),Some(sc_render::InspectionOverlay::Endpoint {object,..}) if object==selected),
                    "endpoint selection retained incompatible net overlay",
                )?;
                if let Some(metadata) = &mut self.metadata {
                    metadata["clk"] = serde_json::json!({"selection":reference,"page":page_metadata,"endpoint_selection":selected,"verified":["source bounds","source geometry identity","page identity","logical anchor coordinates","hidden overlay","endpoint cross-probe"]});
                }
                if self.capture_net {
                    session.select(vec![reference]);
                    self.phase = 7;
                } else {
                    session.browse(sc_ui::Browse::Search("b0".into()));
                    self.phase = 8;
                }
            }
            7 => {
                if session.inspection.net.is_none() {
                    return Ok(None);
                }
                self.phase = 10;
            }
            8 => {
                let Some(rows) = &session.inspection.rows else {
                    return Ok(None);
                };
                let b0 = rows
                    .data
                    .iter()
                    .find(|row| row.name == "b0" && row.object.kind == ObjectKind::Instance)
                    .ok_or("b0 restore missing")?;
                session.select(vec![ObjectRef {
                    key: rows.key,
                    object: b0.object,
                }]);
                self.phase = 9;
            }
            9 => {
                if session.inspection.properties.is_none() {
                    return Ok(None);
                }
                self.phase = 10;
            }
            _ => return Ok(self.metadata.clone()),
        }
        Ok(None)
    }
}
