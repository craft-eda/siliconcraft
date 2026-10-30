//! Source-backed native acceptance, driven only by real session queries.
use sc_view::{
    ObjectKind, ObjectRef,
    request::LayerKind,
    response::{Property, PropertyMaster, PropertyOrientation, PropertyStatus},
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
                    local.scene.as_ref().map(sc_render::Scene::key) == self.previous.map(|o| o.key),
                    "failed open changed displayed identity",
                )?;
                local.disconnect();
                require(
                    local.disconnected
                        && local.scene.as_ref().map(sc_render::Scene::key)
                            == self.previous.map(|o| o.key),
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
            if local.scene.as_ref().map(sc_render::Scene::key) == self.previous.map(|o| o.key) {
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
            self.probe = Probe::default();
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
        metadata["lifecycle"] = serde_json::json!({"failed_open_code":"DB0101","previous_selection":self.previous,"reopened_view":local.scene.as_ref().map(sc_render::Scene::key),"old_reference_rejected":true,"disconnect_retained_stale_scene":true,"previous_server_reaped":true});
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
}
fn require(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(format!("Local source acceptance failed: {message}"))
    }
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
                let scene = session.scene.as_ref().ok_or("Missing real scene")?;
                let label_count = scene
                    .records()
                    .iter()
                    .filter(|r| r.layer == LayerKind::Labels)
                    .count();
                require(
                    label_count == 20,
                    &format!(
                        "expected 20 real instance labels, received {label_count}; metadata {:?}",
                        scene.metadata()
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
                    let objects: BTreeSet<_> = scene
                        .records()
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
                    scene
                        .metadata()
                        .data
                        .unavailable_layers
                        .iter()
                        .any(|u| u.layer == LayerKind::Core && !u.partial),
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
                let expected = if self.phase == 2 { "f0" } else { "b0" };
                let y = if self.phase == 2 { 2720 } else { 0 };
                let orientation = if self.phase == 2 {
                    PropertyOrientation::Fs
                } else {
                    PropertyOrientation::N
                };
                let master = if self.phase == 2 {
                    "sky130_fd_sc_hd__dfxtp_1"
                } else {
                    "sky130_fd_sc_hd__buf_1"
                };
                require(
                    properties
                        .data
                        .properties
                        .contains(&Property::Name(expected.into())),
                    "name",
                )?;
                require(
                    properties
                        .data
                        .properties
                        .contains(&Property::Location { x: 460, y }),
                    "source location",
                )?;
                require(
                    properties
                        .data
                        .properties
                        .contains(&Property::Orientation(orientation)),
                    "source orientation",
                )?;
                require(
                    properties
                        .data
                        .properties
                        .contains(&Property::Status(PropertyStatus::Placed)),
                    "source placement status",
                )?;
                require(properties.data.properties.iter().any(|p|matches!(p,Property::Master(PropertyMaster::LibraryCell {name,..}) if name==master)),"source master")?;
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
                    let scene = session.scene.as_ref().ok_or("Missing real scene")?;
                    require(
                        scene.records().iter().any(|r| {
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
                        scene.pick(point, 0.0, &visibility) == Some(reference),
                        "real canvas pick linkage",
                    )?;
                    require(
                        scene.pick_many(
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
                        scene.pick(point, 0.0, &visibility).is_none(),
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
                    self.phase = 5;
                }
            }
            _ => return Ok(self.metadata.clone()),
        }
        Ok(None)
    }
}
