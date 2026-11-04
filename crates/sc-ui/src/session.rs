#![allow(
    clippy::disallowed_methods,
    reason = "session deadlines and process lifetime are runtime state"
)]
#[cfg(test)]
mod console_tests;
#[cfg(test)]
mod fit_tests;
#[cfg(test)]
mod observation_tests;
mod tiles;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn geometry_status_updates_keep_live_mode_and_paused_or_failed_state() {
        let mut session = test_support::live_status_session();
        session.refresh_text();
        assert_eq!(session.status, "Live · up to date");
        for geometry in ["Ready · local checkpoint", "Loading geometry detail…"] {
            session.refresh_geometry_text(geometry);
            assert_eq!(session.status, "Live · up to date");
        }
        session.set_continuous_update(false);
        session.refresh_geometry_text("Ready · local checkpoint");
        assert_eq!(session.status, "Live · paused");
        session.live.issue = Some("Status unavailable: connection interrupted".into());
        session.refresh_geometry_text("Ready · local checkpoint");
        assert_eq!(
            session.status,
            "Live · paused · Status unavailable: connection interrupted"
        );
        session.expire_display("controlled test expiry".into());
        let expired = session.status.clone();
        session.refresh_geometry_text("Ready · local checkpoint");
        assert_eq!(session.status, expired);
        session.disconnect();
        let disconnected = session.status.clone();
        session.refresh_geometry_text("Ready · local checkpoint");
        assert_eq!(session.status, disconnected);
    }
    #[test]
    fn tile_promotion_keeps_live_status_and_source_availability() {
        let mut session = test_support::live_status_session();
        let bounds = rect([0, 0, 100, 100]);
        session.request_view(bounds);
        let query = test_support::hold_view(&mut session, RequestId(17));
        let tile = test_support::decode_query_with_unavailable(
            test_support::key(),
            vec![],
            false,
            1,
            query.rect,
            vec![sc_view::response::LayerUnavailable {
                layer: LayerKind::Pins,
                reason: "pin source unavailable".into(),
                partial: true,
            }],
        );
        assert!(session.promote_tile(RequestId(17), test_support::key(), tile));
        assert_eq!(
            session.status,
            "Live · up to date · some layers unavailable"
        );
        session.refresh_text();
        assert_eq!(
            session.status,
            "Live · up to date · some layers unavailable"
        );
    }
    #[test]
    fn geometry_status_updates_preserve_checkpoint_availability() {
        let mut session = test_support::connected_session();
        for status in [
            "Ready · local checkpoint",
            "Ready · geometry incomplete",
            "Ready · some layers unavailable",
            "Loading geometry detail…",
        ] {
            session.refresh_geometry_text(status);
            assert_eq!(session.status, status);
        }
    }
    #[test]
    fn measurement_observation_tracks_exact_promoted_request_and_truncation() {
        let mut session = test_support::connected_session();
        session.fit_pending = false;
        let bounds = rect([0, 0, 100, 100]);
        session.request_view(bounds);
        let query = test_support::hold_view(&mut session, RequestId(101));
        assert_eq!(query.lod, 3);
        assert_eq!(session.review_view_request().2, Some(RequestId(101)));
        assert!(!session.review_view_settled());
        assert!(!test_support::deliver_view(
            &mut session,
            RequestId(100),
            test_support::reply([10, 10, 20, 20], true)
        ));
        assert!(!session.review_view_settled());
        assert!(test_support::deliver_view(
            &mut session,
            RequestId(101),
            test_support::reply([10, 10, 20, 20], true)
        ));
        let (display, request) = session.review_view().unwrap();
        assert_eq!(request, RequestId(101));
        assert_eq!(display.key, test_support::key());
        assert!(session.review_view_settled());
        assert!(session.review_measurement(bounds).0);
        assert_eq!(session.review_view_request().3, Some(3));
        assert!(session.scene.as_ref().unwrap().metadata().truncated);
    }
    #[test]
    fn same_viewport_layer_change_replaces_submitted_intent_and_rejects_late_tile() {
        let mut session = test_support::connected_session();
        let bounds = rect([0, 0, 100, 100]);
        session.request_view(bounds);
        session.requested = session.wanted;
        session.tile_request.replace(RequestId(2));
        session.visibility.set(LayerKind::Instances, false);
        session.request_view(bounds);
        let query = session
            .next_tile_query(session.lease.as_ref().unwrap())
            .expect("same viewport with changed layers needs fresh geometry");
        assert_eq!(query.rect, wire_rect(bounds));
        assert_eq!(
            query.layers,
            vec![
                LayerKind::Die,
                LayerKind::Core,
                LayerKind::Rows,
                LayerKind::Pins,
                LayerKind::Blockages,
                LayerKind::Labels,
                LayerKind::Routes,
                LayerKind::Vias,
                LayerKind::PowerPins,
                LayerKind::CellObstructions
            ]
        );
        assert_eq!(session.tile_request.0, None);
        assert!(!session.promote_tile(
            RequestId(2),
            test_support::key(),
            test_support::reply([30, 30, 40, 40], false)
        ));
        assert_eq!(
            session.scene.as_ref().unwrap().records()[0].coordinates,
            [10, 10, 20, 20]
        );
    }
    #[test]
    fn settled_scene_requires_fresh_effective_layers_without_pending_request() {
        let mut session = test_support::connected_session();
        session.fit_pending = false;
        session.request_view(rect([0, 0, 100, 100]));
        session.requested = session.wanted;
        session.proof = Some((
            RequestId(1),
            ViewReply::Tile(test_support::reply([10, 10, 20, 20], false)),
        ));
        assert!(session.review_view_settled());
        session.visibility.set(LayerKind::Instances, false);
        assert!(
            !session.review_view_settled(),
            "direct public visibility edit left stale review proof settled"
        );
        session.request_view(rect([0, 0, 100, 100]));
        assert!(
            session
                .next_tile_query(session.lease.as_ref().unwrap())
                .is_some()
        );
    }
    #[test]
    fn layer_reversal_retries_latest_filter_and_all_off_has_no_fallback() {
        let mut session = test_support::connected_session();
        session.request_view(rect([0, 0, 100, 100]));
        session.requested = session.wanted;
        let default_layers = VisibleLayers::default().query_layers();
        session.visibility.set(LayerKind::Instances, false);
        session.refresh_visible_layers();
        let hidden = test_support::pending_tile_query(&session).unwrap();
        assert!(!hidden.layers.contains(&LayerKind::Instances));
        session.drive(); // Failed admission retains desired intent, without creating a request ID.
        assert_eq!(session.tile_request.0, None);
        session.visibility.set(LayerKind::Instances, true);
        session.refresh_visible_layers();
        assert_eq!(
            test_support::pending_tile_query(&session).unwrap().layers,
            default_layers
        );
        session.tile_request.replace(RequestId(3));
        session.requested = session.wanted;
        session.visibility.set(LayerKind::Instances, false);
        session.refresh_visible_layers();
        assert_eq!(
            test_support::pending_tile_query(&session).unwrap().layers,
            hidden.layers
        );
        assert!(!session.promote_tile(
            RequestId(3),
            test_support::key(),
            test_support::reply([30, 30, 40, 40], false)
        ));
        for layer in LAYERS {
            session.visibility.set(layer, false);
        }
        session.refresh_visible_layers();
        assert_eq!(
            test_support::pending_tile_query(&session).unwrap().layers,
            []
        );
        assert!(
            session.die.is_some(),
            "paint controls must not remove independently acquired die bounds"
        );
        session.visibility.set(LayerKind::Pins, true);
        session.refresh_visible_layers();
        assert_eq!(
            test_support::pending_tile_query(&session).unwrap().layers,
            [LayerKind::Pins]
        );
        session.visibility.port_pins = false;
        session.refresh_visible_layers();
        test_support::mark_view_submitted(&mut session);
        assert!(test_support::pending_tile_query(&session).is_none());
        session.visibility.cell_pins = false;
        session.refresh_visible_layers();
        assert_eq!(
            test_support::pending_tile_query(&session).unwrap().layers,
            []
        );
        session.visibility.port_pins = true;
        session.refresh_visible_layers();
        assert_eq!(
            test_support::pending_tile_query(&session).unwrap().layers,
            [LayerKind::Pins]
        );
    }
    #[test]
    fn direct_layer_edits_are_synchronized_at_the_poll_boundary() {
        let mut session = test_support::connected_session();
        session.wanted = Some(domain());
        session.requested = session.wanted;
        session.tile_request.replace(RequestId(2));
        session.visibility.set(LayerKind::Instances, false);
        session.poll();
        assert_eq!(session.requested, None);
        assert_eq!(session.tile_request.0, None);
        assert_eq!(
            session.visible_layers.query_layers(),
            vec![
                LayerKind::Die,
                LayerKind::Core,
                LayerKind::Rows,
                LayerKind::Pins,
                LayerKind::Blockages,
                LayerKind::Labels,
                LayerKind::Routes,
                LayerKind::Vias,
                LayerKind::PowerPins,
                LayerKind::CellObstructions
            ]
        );
        assert_eq!(
            session.scene.as_ref().unwrap().records()[0].coordinates,
            [10, 10, 20, 20]
        );
    }
    #[test]
    fn paused_and_expired_layer_edits_preserve_display_authority() {
        let mut session = test_support::live_status_session();
        session.request_view(rect([0, 0, 100, 100]));
        session.requested = session.wanted;
        session.set_continuous_update(false);
        let display = session.display;
        session.visibility.set(LayerKind::Instances, false);
        session.refresh_visible_layers();
        assert!(!session.continuous_update());
        assert!(session.inspection_available());
        assert_eq!(session.display, display);
        assert!(session.status.contains("paused"), "{}", session.status);
        assert!(
            session.status.contains("geometry pending"),
            "{}",
            session.status
        );
        assert!(
            !test_support::pending_tile_query(&session)
                .unwrap()
                .layers
                .contains(&LayerKind::Instances)
        );
        session.expire_display("test expiry".into());
        let status = session.status.clone();
        session.visibility.set(LayerKind::Instances, true);
        session.refresh_visible_layers();
        assert!(!session.inspection_available());
        assert!(!session.review_view_settled());
        assert_eq!(session.display, display);
        assert_eq!(session.status, status);
        assert_eq!(
            session.scene.as_ref().unwrap().records()[0].coordinates,
            [10, 10, 20, 20]
        );
        assert_eq!(session.acquiring, None);
    }
    #[test]
    fn review_settled_requires_current_tile_no_pending_fit_and_valid_authority() {
        let mut session = test_support::connected_session();
        let bounds = wire_rect(rect([0, 0, 100, 100]));
        session.wanted = Some(bounds);
        session.requested = Some(bounds);
        session.fit_pending = false;
        assert!(
            !session.review_view_settled(),
            "a scene without correlated proof was accepted"
        );
        session.proof = Some((
            RequestId(1),
            ViewReply::Tile(test_support::reply([10, 10, 20, 20], false)),
        ));
        assert!(session.review_view_settled());
        session.fit_pending = true;
        assert!(!session.review_view_settled());
        session.fit_pending = false;
        session.tile_request.replace(RequestId(2));
        assert!(!session.review_view_settled());
        session.tile_request.take(RequestId(2));
        session.requested = None;
        assert!(!session.review_view_settled());
        session.requested = Some(bounds);
        session.disconnect();
        assert!(
            !session.review_view_settled(),
            "stale authority was accepted"
        );
    }
    #[test]
    fn viewport_guard_rejects_an_already_delivered_old_reply() {
        let mut guard = LatestRequest::default();
        guard.replace(RequestId(2));
        guard.replace(RequestId(3));
        assert!(!guard.take(RequestId(2)));
        assert!(guard.take(RequestId(3)));
        assert!(!guard.take(RequestId(3)));
    }
    #[test]
    fn cancelled_b_busy_c_then_b_submits_fresh_query_and_accepts_only_fresh_b() {
        use test_support::{key, reply};
        let mut session =
            Session::open("test.sckpt".into(), Some("/missing/test-sc".into())).unwrap();
        let lease = Lease {
            lease: sc_view::LeaseId(1),
            key: key(),
            idle_ms: 60000,
        };
        session.bounds_done = true;
        session.lease = Some(lease.clone());
        let a = rect([0, 0, 100, 100]);
        let b = rect([100, 0, 200, 100]);
        let c = rect([200, 0, 300, 100]);
        session.scene = Some(Scene::from_tile(key(), reply([0, 0, 100, 100], false)).unwrap());
        session.requested = Some(wire_rect(a));
        session.request_view(b);
        assert_eq!(session.next_tile_query(&lease).unwrap().rect, wire_rect(b));
        session.tile_request.replace(RequestId(2));
        session.requested = Some(wire_rect(b));
        let old_b = reply([100, 0, 200, 100], false);
        session.request_view(c);
        assert_eq!(session.next_tile_query(&lease).unwrap().rect, wire_rect(c));
        session.drive(); // No client admission: this models a Busy replacement without inventing an ID.
        assert!(session.tile_request.0.is_none());
        session.request_view(b);
        let fresh = session
            .next_tile_query(&lease)
            .expect("returning to canceled B must require a new query");
        assert_eq!(fresh.rect, wire_rect(b));
        assert!(!session.promote_tile(RequestId(2), key(), old_b));
        assert_eq!(
            session.scene.as_ref().unwrap().records()[0].coordinates,
            [0, 0, 100, 100]
        );
        session.tile_request.replace(RequestId(4));
        session.requested = Some(fresh.rect);
        assert!(!session.promote_tile(RequestId(3), key(), reply([200, 0, 300, 100], false)));
        assert!(session.promote_tile(RequestId(4), key(), reply([100, 0, 200, 100], false)));
        assert_eq!(session.scene.as_ref().unwrap().key(), key());
        assert_eq!(
            session.scene.as_ref().unwrap().records()[0].coordinates,
            [100, 0, 200, 100]
        );
    }
    #[test]
    fn absent_die_bootstrap_never_schedules_a_design_fit() {
        let mut session =
            Session::open("test.sckpt".into(), Some("/missing/test-sc".into())).unwrap();
        session.apply_bounds(&test_support::decode(vec![], false));
        assert!(session.die.is_none());
        assert!(!session.fit_pending, "absent die scheduled an inferred fit");
        assert_eq!(
            session.design_fit_message(),
            Some("Fit design unavailable: checkpoint has no stored die bounds.")
        );
        assert!(session.status.contains("Fit design unavailable"));
    }
    #[test]
    fn disconnected_absent_die_fit_preserves_stale_status() {
        let mut session = test_support::absent_die_session();
        session.disconnect();
        let status = session.status.clone();
        session.fit_design();
        assert_eq!(session.status, status);
        assert!(session.status.starts_with("Stale / disconnected:"));
        assert!(
            session
                .design_fit_message()
                .unwrap()
                .contains("no stored die bounds")
        );
        assert!(!session.fit_pending);
    }
    #[test]
    fn serve_argv_preserves_option_like_checkpoint_and_literal_paths() {
        let command = serve_command(
            Path::new("/a b/sc"),
            Path::new("--a b';$().sckpt"),
            Path::new("/tmp/s a"),
        );
        assert_eq!(command.get_program(), "/a b/sc");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["serve", "--run", "/tmp/s a", "--", "--a b';$().sckpt"]
        );
        assert!(command.get_current_dir().is_none());
    }
}
mod history;
mod live;
#[cfg(test)]
mod live_tests;
pub(crate) mod managed;
#[cfg(test)]
mod net_ownership_tests;
use crate::inspection::{Browse, Inspection};
use managed::{Managed, ManagedEvent};
use sc_core::geom::{Point, Rect as CoreRect};
use sc_render::{Rect, Scene, SceneVisibility, Viewport};
use sc_view::{
    ObjectRef, RequestId,
    client::{Client, ClientEvent, DisplayRequest, ViewReply},
    limits::{LimitConfig, Limits},
    request::{
        AcquireLatest, HierarchyQuery, LayerKind, NetQuery, PropertiesQuery, Request, SearchQuery,
        TileQuery,
    },
    response::Lease,
};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// Explicit ownership mode for a local service.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LocalMode {
    #[default]
    CheckpointReadOnly,
    Live {
        command_run: PathBuf,
    },
}
/// Literal paths and caller-selected policy for a local open.
#[derive(Clone, Debug)]
pub struct LocalOpenOptions {
    pub checkpoint: PathBuf,
    pub executable: Option<PathBuf>,
    pub mode: LocalMode,
    pub limits: LimitConfig,
}
/// Fixed completion facts recorded only after the service has been reaped.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct LocalExit {
    pub code: Option<i32>,
    pub success: bool,
    pub graceful_requested: bool,
    pub retained_stderr_bytes: usize,
}
pub type LocalExitObserver = std::sync::Arc<std::sync::Mutex<Option<LocalExit>>>;
impl LocalOpenOptions {
    #[must_use]
    pub fn checkpoint(checkpoint: PathBuf, executable: Option<PathBuf>) -> Self {
        Self {
            checkpoint,
            executable,
            mode: LocalMode::CheckpointReadOnly,
            limits: LimitConfig::default(),
        }
    }
    fn resolve(&self) -> Result<sc_view::limits::ResolvedLimits, String> {
        if self.checkpoint.as_os_str().is_empty() {
            return Err("Checkpoint path is required".into());
        }
        let mut config = self.limits.clone();
        if let LocalMode::Live { command_run } = &self.mode {
            if command_run.as_os_str().is_empty() {
                return Err("Live session requires a Work directory".into());
            }
            config.lease_per_client.get_or_insert(2);
        }
        let policy = config.resolve().map_err(|e| e.to_string())?;
        if std::time::Instant::now()
            .checked_add(std::time::Duration::from_millis(policy.limits.refresh_ms))
            .is_none()
        {
            return Err("refresh_ms exceeds the local clock range".into());
        }
        Ok(policy)
    }
}

#[derive(Default)]
struct LatestRequest(Option<RequestId>);
impl LatestRequest {
    fn replace(&mut self, id: RequestId) {
        self.0 = Some(id);
    }
    fn take(&mut self, id: RequestId) -> bool {
        if self.0 != Some(id) {
            return false;
        }
        self.0 = None;
        true
    }
}
fn serve_command(executable: &Path, checkpoint: &Path, run: &Path) -> Command {
    let mut command = Command::new(executable);
    command
        .arg("serve")
        .arg("--run")
        .arg(run)
        .arg("--")
        .arg(checkpoint);
    command
}
fn configured_serve_command(
    executable: &Path,
    options: &LocalOpenOptions,
    run: &Path,
    limits_file: Option<&Path>,
) -> Command {
    if limits_file.is_none() && options.mode == LocalMode::CheckpointReadOnly {
        return serve_command(executable, &options.checkpoint, run);
    }
    let mut command = Command::new(executable);
    command.arg("serve").arg("--run").arg(run);
    if let Some(file) = limits_file {
        command.arg("--limits").arg(file);
    }
    if let LocalMode::Live { command_run } = &options.mode {
        command.arg("--live").arg("--command-run").arg(command_run);
    }
    command.arg("--").arg(&options.checkpoint);
    command
}
pub fn rect(bounds: [i32; 4]) -> Rect {
    let [x, y, right, top] = bounds.map(f64::from);
    Rect {
        x,
        y,
        width: right - x,
        height: top - y,
    }
}
fn wire_rect(bounds: Rect) -> CoreRect {
    #[allow(clippy::cast_possible_truncation)] // Explicit clamp to the protocol's exact coordinate domain.
    fn coord(value: f64) -> i32 {
        value.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    }
    CoreRect {
        lo: Point {
            x: coord(bounds.x.floor()),
            y: coord(bounds.y.floor()),
        },
        hi: Point {
            x: coord((bounds.x + bounds.width).ceil()),
            y: coord((bounds.y + bounds.height).ceil()),
        },
    }
}
fn domain() -> CoreRect {
    CoreRect {
        lo: Point {
            x: i32::MIN,
            y: i32::MIN,
        },
        hi: Point {
            x: i32::MAX,
            y: i32::MAX,
        },
    }
}
const LAYERS: [LayerKind; LayerKind::COUNT] = LayerKind::ALL;

/// Fixed identity for the existing bounded protocol layer selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VisibleLayers([bool; LayerKind::COUNT]);
impl VisibleLayers {
    fn from_visibility(visibility: &SceneVisibility) -> Self {
        Self(LAYERS.map(|layer| {
            visibility.show(layer)
                && (layer != LayerKind::Pins || visibility.port_pins || visibility.cell_pins)
        }))
    }
    fn query_layers(self) -> Vec<LayerKind> {
        LAYERS
            .into_iter()
            .zip(self.0)
            .filter_map(|(layer, show)| show.then_some(layer))
            .collect()
    }
}
impl Default for VisibleLayers {
    fn default() -> Self {
        Self::from_visibility(&SceneVisibility::default())
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    #[allow(
        clippy::too_many_lines,
        reason = "explicit consistent net page and canonical frame form one decoder test input"
    )]
    pub fn net_page(
        key: sc_view::ViewKey,
    ) -> sc_view::cache::ReplyHandle<sc_view::response::QueryResult<sc_view::response::NetPage>>
    {
        use sc_view::{
            ObjectId, ObjectKind,
            client::ResponseDecoder,
            frame::{Frame, FrameKind, encode_frame},
            request::Cursor,
            response::*,
        };
        let object = |kind, raw| ObjectId { kind, raw };
        let net = object(ObjectKind::Net, 0);
        let pin = object(ObjectKind::Pin, 3);
        let data = NetPage {
            net,
            joined: JoinedNet::Unavailable {
                reason: PathUnavailable::SharedOrCyclic,
            },
            total_endpoints: 2051,
            omitted_endpoints: 2047,
            unavailable_geometry: 1,
            omitted_connections: 1,
            endpoints: vec![
                NetEndpoint {
                    object: pin,
                    owner: object(ObjectKind::Instance, 1),
                    name: "CLK".into(),
                    bit: None,
                    net,
                    geometry: EndpointGeometry::Available {
                        source: pin,
                        bounds: [10, 20, 30, 40],
                        anchor: [10, 20],
                        technology_layer: None,
                    },
                },
                NetEndpoint {
                    object: object(ObjectKind::Pin, 4),
                    owner: object(ObjectKind::Instance, 2),
                    name: "A".into(),
                    bit: None,
                    net,
                    geometry: EndpointGeometry::Available {
                        source: object(ObjectKind::Pin, 4),
                        bounds: [50, 20, 70, 40],
                        anchor: [50, 20],
                        technology_layer: None,
                    },
                },
                NetEndpoint {
                    object: object(ObjectKind::Pin, 5),
                    owner: object(ObjectKind::Instance, 3),
                    name: "B".into(),
                    bit: None,
                    net,
                    geometry: EndpointGeometry::Available {
                        source: object(ObjectKind::Pin, 5),
                        bounds: [90, 20, 110, 40],
                        anchor: [90, 20],
                        technology_layer: None,
                    },
                },
                NetEndpoint {
                    object: object(ObjectKind::Port, 0),
                    owner: object(ObjectKind::Module, 0),
                    name: "clk".into(),
                    bit: Some(-1),
                    net,
                    geometry: EndpointGeometry::Unavailable {
                        reason: EndpointUnavailable::NoPhysicalIo,
                    },
                },
            ],
            connections: vec![LogicalConnection {
                kind: ConnectionKind::LogicalConnection,
                from: pin,
                to: object(ObjectKind::Pin, 4),
                coordinates: [10, 20, 50, 20],
            }],
        };
        let limits = Limits {
            tile_records: 1,
            ..Limits::default()
        };
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder
            .expect(
                RequestId(9),
                &Request::NetQuery(NetQuery {
                    key,
                    lease: sc_view::LeaseId(1),
                    net,
                    limit: 4,
                    cursor: None,
                }),
            )
            .unwrap();
        let page = QueryResult {
            key,
            data,
            truncated: true,
            next: Some(Cursor("continuation".into())),
        };
        let bytes = encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 9,
                payload: serde_json::to_vec(
                    &serde_json::json!({"jsonrpc":"2.0","id":"9","result":page}),
                )
                .unwrap(),
            },
            &limits,
        )
        .unwrap();
        let ViewReply::Net(page) = decoder.feed(&bytes).unwrap().pop().unwrap().1.unwrap() else {
            panic!("expected real decoded net page");
        };
        page
    }
    pub fn key() -> sc_view::ViewKey {
        sc_view::ViewKey {
            session: sc_view::SessionId([7; 16]),
            design: 1,
            generation: 0,
            epoch: 0,
            revision: 0,
        }
    }
    pub fn absent_die_session() -> Session {
        let mut session =
            Session::open("test.sckpt".into(), Some("/missing/test-sc".into())).unwrap();
        session.apply_bounds(&decode(vec![], false));
        session.scene =
            Some(Scene::from_tile(key(), reply([10000, 20000, 10100, 20300], true)).unwrap());
        session
    }
    pub fn connected_session() -> Session {
        let mut session =
            Session::open("test.sckpt".into(), Some("/missing/test-sc".into())).unwrap();
        session.bounds_done = true;
        session.die = Some(rect([0, 0, 100, 100]));
        session.fit_pending = true;
        session.lease = Some(Lease {
            lease: sc_view::LeaseId(1),
            key: key(),
            idle_ms: 60000,
        });
        session.display = Some(DisplayRequest {
            connection: 1,
            lease: sc_view::LeaseId(1),
            generation: 1,
            key: key(),
        });
        session.scene = Some(Scene::from_tile(key(), reply([10, 10, 20, 20], false)).unwrap());
        session
    }
    pub fn live_status_session() -> Session {
        let mut session = connected_session();
        session.mode = LocalMode::Live {
            command_run: PathBuf::from("test-status-work"),
        };
        session
    }
    pub fn pending_rect(session: &Session) -> Option<CoreRect> {
        session.wanted
    }
    pub fn pending_tile_query(session: &Session) -> Option<TileQuery> {
        session.next_tile_query(session.lease.as_ref()?)
    }
    pub fn mark_view_submitted(session: &mut Session) {
        session.requested = session.wanted;
        session.requested_layers = session.visible_layers;
    }
    pub fn hold_view(session: &mut Session, id: RequestId) -> TileQuery {
        let query = pending_tile_query(session).expect("new canvas query");
        mark_view_submitted(session);
        session.tile_request.replace(id);
        query
    }
    pub fn deliver_view(
        session: &mut Session,
        id: RequestId,
        tile: sc_view::cache::ReplyHandle<sc_view::client::TileReply>,
    ) -> bool {
        session.promote_tile(id, key(), tile)
    }
    pub fn submitted_rect(session: &Session) -> Option<CoreRect> {
        session.requested
    }
    pub fn expire(session: &mut Session) {
        session.expire_display("controlled test expiry".into());
    }
    pub fn reply(
        bounds: [i32; 4],
        truncated: bool,
    ) -> sc_view::cache::ReplyHandle<sc_view::client::TileReply> {
        decode(
            vec![sc_view::tile::TileRecord {
                layer: LayerKind::Instances,
                object: Some(sc_view::ObjectId {
                    kind: sc_view::ObjectKind::Instance,
                    raw: 0,
                }),
                coordinates: bounds,
                value: sc_view::tile::RecordValue::Rectangle,
            }],
            truncated,
        )
    }
    pub fn decode(
        records: Vec<sc_view::tile::TileRecord>,
        truncated: bool,
    ) -> sc_view::cache::ReplyHandle<sc_view::client::TileReply> {
        decode_for(key(), records, truncated)
    }
    pub fn decode_for(
        key: sc_view::ViewKey,
        records: Vec<sc_view::tile::TileRecord>,
        truncated: bool,
    ) -> sc_view::cache::ReplyHandle<sc_view::client::TileReply> {
        decode_query(key, records, truncated, 1, domain())
    }
    pub fn decode_query(
        key: sc_view::ViewKey,
        records: Vec<sc_view::tile::TileRecord>,
        truncated: bool,
        tile_id: u64,
        rect: CoreRect,
    ) -> sc_view::cache::ReplyHandle<sc_view::client::TileReply> {
        decode_query_with_unavailable(key, records, truncated, tile_id, rect, vec![])
    }
    pub fn decode_query_with_unavailable(
        key: sc_view::ViewKey,
        records: Vec<sc_view::tile::TileRecord>,
        truncated: bool,
        tile_id: u64,
        rect: CoreRect,
        unavailable: Vec<sc_view::response::LayerUnavailable>,
    ) -> sc_view::cache::ReplyHandle<sc_view::client::TileReply> {
        use sc_view::{
            client::ResponseDecoder,
            frame::{Frame, FrameKind, encode_frame},
            response::{QueryResult, TileMetadata},
            tile::{Tile, encode_tile},
        };
        let limits = Limits::default();
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder
            .expect(
                RequestId(1),
                &Request::TileQuery(TileQuery {
                    min_area: 0,
                    bounds: sc_view::request::TileBounds::Clipped,
                    lease: sc_view::LeaseId(1),
                    key,
                    rect,
                    lod: 3,
                    layers: LAYERS.to_vec(),
                    max_records: 128,
                }),
            )
            .unwrap();
        let meta = QueryResult {
            key,
            data: TileMetadata {
                tile_id,
                unavailable_layers: unavailable,
                technology_layers: vec![],
            },
            truncated,
            next: None,
        };
        let frame = |kind, payload| {
            encode_frame(
                &Frame {
                    kind,
                    request_id: 1,
                    payload,
                },
                &limits,
            )
            .unwrap()
        };
        let encoded = frame(
            FrameKind::Json,
            serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"1","result":meta}))
                .unwrap(),
        );
        assert_eq!(
            decoder.feed(&encoded).unwrap().len(),
            0,
            "metadata alone must not be displayable"
        );
        let tile = Tile {
            key,
            tile_id,
            lod: 3,
            records,
            label_pool: vec![],
        };
        let encoded = frame(FrameKind::Tile, encode_tile(&tile, &limits).unwrap());
        let mut replies = decoder.feed(&encoded).unwrap();
        let ViewReply::Tile(reply) = replies.pop().unwrap().1.unwrap() else {
            panic!("expected correlated tile")
        };
        reply
    }
}

/// One fixed-checkpoint session. Its owner never blocks the UI on a process or file.
#[derive(Clone, Copy, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "coverage readiness, completeness and source availability are independent"
)]
pub struct ReviewCoverage {
    pub display: DisplayRequest,
    pub interest_generation: u64,
    pub tile_requests: u64,
    pub pending: Option<RequestId>,
    pub requested: Option<CoreRect>,
    pub current_ready: bool,
    pub settled: bool,
    pub detail_complete: bool,
    pub resource_incomplete: bool,
    pub source_partial: bool,
    pub region_capacity: usize,
    pub max_records_per_tile: u32,
    pub work: Option<ReviewTileWork>,
    pub retained_bytes: Option<u64>,
    pub resident_remaining_bytes: Option<u64>,
}
/// A fixed-size, on-demand snapshot. No per-frame history is retained.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct ReviewTileWork {
    pub roots: usize,
    pub wanted: usize,
    pub cached: usize,
    pub terminal: usize,
    pub scheduler_pending: bool,
    pub interest_rejected: bool,
    pub index_budget_blocked: bool,
}
/// Connection-wide counters for explicitly enabled review instrumentation.
#[derive(Clone, Copy, Debug)]
pub struct ReviewCounters {
    pub connection: u64,
    pub stream_read_bytes: u64,
    pub stream_written_bytes: u64,
    pub tile_requests: u64,
    pub decoded_tiles: u64,
    pub tile_decode_ns: u64,
    pub cover_prepare_ns: u64,
    pub cache_hits: u64,
}
#[expect(
    clippy::struct_excessive_bools,
    reason = "session lifecycle and independent UI states are tracked separately"
)]
pub struct Session {
    console: crate::console::Attachment,
    prepared_console: Option<crate::console::PreparedConsole>,
    stable_screen: Option<egui::Rect>,
    stable_refused: bool,
    stable: Option<tiles::StableTiles>,
    foreground_turn: usize,
    pub(crate) events: crate::events::Attachment,
    pub(crate) history: history::History,
    managed: Managed,
    client: Option<Client>,
    limits: Limits,
    lease: Option<Lease>,
    display: Option<DisplayRequest>,
    acquiring: Option<RequestId>,
    bounds_request: Option<RequestId>,
    bounds_done: bool,
    tile_request: LatestRequest,
    wanted: Option<CoreRect>,
    requested: Option<CoreRect>,
    visible_layers: VisibleLayers,
    requested_layers: VisibleLayers,
    proof: Option<(RequestId, ViewReply)>,
    mode: LocalMode,
    live: live::Refresh,
    target: Option<sc_view::client::LocalTarget>,
    pub checkpoint: PathBuf,
    pub scene: Option<Scene>,
    pub(crate) cover: Option<sc_render::SceneCover>,
    pub die: Option<Rect>,
    pub viewport: Viewport,
    pub visibility: SceneVisibility,
    technology_failed_key: Option<sc_view::ViewKey>,
    pub inspection: Inspection,
    pub fit_pending: bool,
    pub fit_target: Option<Rect>,
    pub canvas: Option<egui::Rect>,
    pub canvas_layer: Option<egui::LayerId>,
    pub pointer: Option<[f64; 2]>,
    pub status: String,
    pub diagnostics: Vec<String>,
    pub disconnected: bool,
}
fn foreground_order(start: usize) -> [usize; 9] {
    std::array::from_fn(|offset| (start + offset) % 9)
}
impl Session {
    pub(crate) fn begin_stable_opening(&mut self, screen: egui::Rect) -> Result<(), &'static str> {
        if !screen.is_finite() || screen.width() <= 0.0 || screen.height() <= 0.0 {
            return Err("window extent is unavailable");
        }
        if self.stable_screen.is_none() {
            self.stable_screen = Some(screen);
        }
        Ok(())
    }
    #[cfg(test)]
    fn stable_coverage_ready(&self) -> bool {
        self.stable
            .as_ref()
            .is_some_and(|stable| stable.cover.is_some())
            && self.inspection_available()
    }
    pub(crate) fn stable_cover(&self) -> Option<&sc_render::SceneCover> {
        self.cover.as_ref()
    }
    /// Open a session registered for cleanup after its enclosing event loop.
    /// # Errors
    /// Reports policy and worker startup errors, or an ended enclosing lifetime.
    pub fn open_tracked(
        checkpoint: PathBuf,
        executable: Option<PathBuf>,
        workers: &crate::SessionWorkers,
    ) -> Result<Self, String> {
        Self::open_with_workers(checkpoint, executable, Some(workers))
    }
    /// Observe background server reaping and directory cleanup without joining.
    #[must_use]
    pub fn shutdown_observer(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.managed.finished.clone()
    }
    /// Completion evidence for maintained review; read only after the outer loop drains.
    #[must_use]
    pub fn local_exit_observer(&self) -> LocalExitObserver {
        self.managed.exit.clone()
    }
    /// Exact displayed view and complete scene request for maintained review.
    #[must_use]
    pub fn review_view(&self) -> Option<(DisplayRequest, RequestId)> {
        Some((self.display?, self.proof.as_ref()?.0))
    }
    /// Desired and submitted coverage plus the currently pending tile request.
    /// Accepted coverage is recorded by the review helper only once that exact scene settles.
    #[must_use]
    pub fn review_view_request(
        &self,
    ) -> (
        Option<CoreRect>,
        Option<CoreRect>,
        Option<RequestId>,
        Option<u8>,
    ) {
        if let Some(stable) = &self.stable {
            return (
                self.wanted,
                stable.current_ready.then_some(self.wanted).flatten(),
                stable.pending.map(|(id, _)| id),
                None,
            );
        }
        let lod = self.proof.as_ref().and_then(|(_, reply)| match reply {
            ViewReply::Tile(tile) => Some(tile.tile.lod),
            _ => None,
        });
        (self.wanted, self.requested, self.tile_request.0, lod)
    }
    /// Whether the supplied scene matches the last requested canvas bounds.
    #[must_use]
    pub fn review_view_settled(&self) -> bool {
        if let Some(stable) = &self.stable {
            return self.ready() && !self.fit_pending && stable.settled();
        }
        self.ready()
            && !self.fit_pending
            && self.tile_request.0.is_none()
            && self.wanted == self.requested
            && self.requested_layers == VisibleLayers::from_visibility(&self.visibility)
            && self.review_view().is_some()
    }
    /// Small read-only measurement summary for the maintained review helper.
    #[must_use]
    pub fn review_measurement(
        &self,
        bounds: Rect,
    ) -> (bool, [bool; LayerKind::COUNT], Option<u64>) {
        (
            self.wanted == Some(wire_rect(bounds))
                && self
                    .stable
                    .as_ref()
                    .map_or(self.requested == self.wanted, |stable| stable.current_ready),
            VisibleLayers::from_visibility(&self.visibility).0,
            self.client
                .as_ref()
                .map(sc_view::client::Client::retained_bytes),
        )
    }
    /// Whole-cover authority, work state and source availability for maintained review.
    #[must_use]
    pub fn review_coverage(&self) -> Option<ReviewCoverage> {
        let display = self.display?;
        if let Some(stable) = &self.stable {
            return Some(ReviewCoverage {
                display,
                interest_generation: stable.interest_generation(),
                tile_requests: stable.request_count(),
                pending: stable.pending.map(|(id, _)| id),
                requested: self.wanted,
                current_ready: stable.current_ready,
                settled: stable.settled(),
                detail_complete: stable.detail_complete,
                resource_incomplete: stable.incomplete,
                source_partial: stable.source_partial,
                region_capacity: stable.region_capacity(),
                max_records_per_tile: stable.record_limit(),
                work: Some(stable.review_work()),
                retained_bytes: self.client.as_ref().map(Client::retained_bytes),
                resident_remaining_bytes: self
                    .client
                    .as_ref()
                    .and_then(Client::foreground_resident_remaining),
            });
        }
        let scene = self.scene.as_ref()?;
        Some(ReviewCoverage {
            display,
            interest_generation: 0,
            tile_requests: u64::from(self.proof.is_some()),
            pending: self.tile_request.0,
            requested: self.requested,
            current_ready: true,
            settled: self.review_view_settled(),
            detail_complete: !scene.metadata().truncated,
            resource_incomplete: scene.metadata().truncated,
            source_partial: !scene.metadata().data.unavailable_layers.is_empty(),
            region_capacity: 1,
            max_records_per_tile: u32::try_from(self.limits.tile_records).ok()?,
            work: None,
            retained_bytes: self.client.as_ref().map(Client::retained_bytes),
            resident_remaining_bytes: self
                .client
                .as_ref()
                .and_then(Client::foreground_resident_remaining),
        })
    }
    /// The current same-authority spatial cover, when stable tiles are active.
    #[must_use]
    pub fn review_cover(&self) -> Option<&sc_render::SceneCover> {
        self.cover.as_ref()
    }
    /// Snapshot bounded connection counters when review instrumentation is enabled.
    #[must_use]
    pub fn review_counters(&self) -> Option<ReviewCounters> {
        let counters = self.client.as_ref()?.review_counters()?;
        Some(ReviewCounters {
            connection: self.display?.connection,
            stream_read_bytes: counters.stream_read_bytes,
            stream_written_bytes: counters.stream_written_bytes,
            tile_requests: counters.tile_requests,
            decoded_tiles: counters.decoded_tiles,
            tile_decode_ns: counters.tile_decode_ns,
            cover_prepare_ns: counters.cover_prepare_ns,
            cache_hits: counters.cache_hits,
        })
    }
    /// Schedule a local checkpoint open without waiting for process or filesystem work.
    /// # Errors
    /// Reports invalid policy limits or failure to start the owner thread.
    pub fn open(checkpoint: PathBuf, executable: Option<PathBuf>) -> Result<Self, String> {
        Self::open_with_workers(checkpoint, executable, None)
    }
    fn open_with_workers(
        checkpoint: PathBuf,
        executable: Option<PathBuf>,
        workers: Option<&crate::SessionWorkers>,
    ) -> Result<Self, String> {
        Self::open_configured(
            LocalOpenOptions::checkpoint(checkpoint, executable),
            workers,
        )
    }
    /// Open with explicit local mode and policy. Filesystem work stays on the owner.
    /// # Errors
    /// Reports invalid options, inconsistent policy or closed worker admission.
    pub fn open_configured(
        options: LocalOpenOptions,
        workers: Option<&crate::SessionWorkers>,
    ) -> Result<Self, String> {
        Self::open_configured_with_wake(options, workers, None)
    }
    pub(crate) fn open_configured_with_wake(
        options: LocalOpenOptions,
        workers: Option<&crate::SessionWorkers>,
        wake: Option<sc_view::client::WakeNotifier>,
    ) -> Result<Self, String> {
        let policy = options.resolve()?;
        let mode = options.mode.clone();
        let checkpoint = options.checkpoint.clone();
        let start = || Managed::configured_with_wake(options, policy.limits.clone(), wake);
        let managed = if let Some(workers) = workers {
            workers.start(start)?
        } else {
            start()?
        };
        Ok(Self {
            console: crate::console::Attachment::Initializing,
            prepared_console: None,
            stable_screen: None,
            stable_refused: false,
            stable: None,
            foreground_turn: 0,
            events: crate::events::Attachment::Initializing,
            history: history::History::default(),
            managed,
            client: None,
            limits: policy.limits.clone(),
            lease: None,
            display: None,
            acquiring: None,
            bounds_request: None,
            bounds_done: false,
            tile_request: LatestRequest::default(),
            wanted: None,
            requested: None,
            visible_layers: VisibleLayers::default(),
            requested_layers: VisibleLayers::default(),
            proof: None,
            mode: mode.clone(),
            live: live::Refresh::new(std::time::Instant::now()),
            target: None,
            checkpoint,
            scene: None,
            cover: None,
            die: None,
            viewport: Viewport::physical(),
            visibility: SceneVisibility::default(),
            technology_failed_key: None,
            inspection: Inspection::default(),
            fit_pending: false,
            fit_target: None,
            canvas: None,
            canvas_layer: None,
            pointer: None,
            status: "Connecting to local session…".into(),
            diagnostics: policy.startup_note.into_iter().chain(Some(format!("Local mode: {mode:?}; lease_per_client={}. Local owner policy: startup_timeout_ms=15000, poll_ms=10, diagnostic_bytes=65536.",policy.limits.lease_per_client))).collect(),
            disconnected: false,
        })
    }
    #[must_use]
    pub fn ready(&self) -> bool {
        (if self.stable_screen.is_some() {
            self.stable_cover().is_some()
        } else {
            self.scene.is_some()
        }) && self.inspection_available()
    }
    /// Retain the last coherent view while stopping unavailable local inspection actions.
    pub fn disconnect(&mut self) {
        self.fail("Inspection disconnected. Reopen the checkpoint to reconnect.".into());
    }
    pub fn poll(&mut self) {
        self.refresh_visible_layers();
        while let Some(event) = self.managed.poll() {
            match event {
                ManagedEvent::Started(client, target) => {
                    self.history_connection_changed();
                    self.client = Some(*client);
                    self.target = Some(target);
                }
                ManagedEvent::Failed(error) => self.fail(error),
            }
        }
        let events = self.client.as_mut().map_or_else(Vec::new, Client::poll);
        for event in events {
            match event {
                ClientEvent::Disconnected(error) => {
                    self.events.disconnected();
                    let message = error.to_string();
                    if let crate::console::Attachment::Ready(console) = &mut self.console {
                        console.disconnected(error);
                    }
                    self.fail(message);
                }
                ClientEvent::Response {
                    request,
                    reply: Err(error),
                } => {
                    if let Some(stable) = &mut self.stable
                        && stable.owns(request)
                    {
                        stable.failed_with_error(request, &error);
                        self.status = format!("Geometry incomplete: {error}");
                        continue;
                    }
                    if self.route_consumers(request, Err(error.clone())) {
                        continue;
                    }
                    if self.handle_refresh_error(request, &error) {
                        continue;
                    }
                    if matches!(
                        error.kind,
                        sc_view::error::ErrorKind::LeaseExpired
                            | sc_view::error::ErrorKind::StaleView
                    ) {
                        self.expire_display(error.to_string());
                    } else if self.inspection.property_request == Some(request)
                        || self.inspection.rows_request == Some(request)
                        || self.inspection.net_request == Some(request)
                    {
                        self.inspection.property_request =
                            self.inspection.property_request.filter(|id| *id != request);
                        self.inspection.rows_request =
                            self.inspection.rows_request.filter(|id| *id != request);
                        self.inspection.net_request =
                            self.inspection.net_request.filter(|id| *id != request);
                        self.inspection.error = Some(error.to_string());
                    } else if self.tile_request.take(request) {
                        self.requested = None;
                        self.status = format!("Geometry unavailable: {error}");
                    } else {
                        self.fail(error.to_string());
                    }
                }
                ClientEvent::Response {
                    request,
                    reply: Ok(reply),
                } => {
                    if !self.route_consumers(request, Ok(reply.clone())) {
                        self.apply(request, reply);
                    }
                }
            }
        }
        self.drive_after_events();
        self.sync_technology_visibility();
    }
    fn sync_technology_visibility(&mut self) {
        let Some(scene) = self.scene.as_ref().or_else(|| {
            self.cover
                .as_ref()
                .and_then(|cover| cover.regions().first().map(|region| &region.scene))
        }) else {
            return;
        };
        let key = scene.key();
        if self.visibility.technology_scope() == Some(key)
            || self.technology_failed_key == Some(key)
        {
            return;
        }
        let count = scene.metadata().data.technology_layers.len();
        let catalog = scene.metadata_handle().clone();
        self.visibility.clear_technology_scope();
        self.technology_failed_key = Some(key);
        let Some(bytes) = SceneVisibility::technology_storage_bytes(count) else {
            return;
        };
        let Some(client) = self.client.as_ref() else {
            return;
        };
        if let Ok(credit) = client.reserve_foreground_resident_bytes(bytes)
            && self.visibility.set_technology_scope(key, catalog, credit)
        {
            self.technology_failed_key = None;
        }
    }
    fn drive_after_events(&mut self) {
        self.settle_foreground();
        if !self.disconnected
            && !self.live.expired
            && let (Some(client), Some(display)) = (&self.client, &self.display)
            && !client.view_is_valid(display)
        {
            self.expire_display(
                "Displayed lease expired; resume to reacquire accepted data.".into(),
            );
        }
        self.start_stable_if_ready();
        self.start_candidate_stable_if_ready();
        let boot_wait = self.stable_screen.is_some()
            && self.display.is_some()
            && self.bounds_done
            && self.stable.is_none()
            || self.candidate_bootstrap_waiting();
        let pooled = self.stable.is_some() || self.candidate_has_stable();
        if !self.disconnected && !boot_wait && !pooled {
            if let Some(client) = &mut self.client {
                self.events.drive(client, std::time::Instant::now());
            }
            self.drive_refresh(std::time::Instant::now());
            if self.inspection_available() || !self.is_live() && self.display.is_none() {
                self.drive();
            }
        }
        if !self.disconnected && pooled {
            self.drive_foreground_fair();
        }
        let displayed = self
            .inspection_available()
            .then(|| self.displayed_key())
            .flatten();
        if !pooled
            && !boot_wait
            && let (crate::console::Attachment::Ready(console), Some(client)) =
                (&mut self.console, &mut self.client)
        {
            console.poll(client, displayed);
        }
    }
    fn settle_foreground(&mut self) {
        loop {
            let Some(client) = &mut self.client else {
                return;
            };
            if !client.foreground_pool_configured() || client.retry_foreground_settlement().is_ok()
            {
                return;
            }
            let reclaimed = self
                .stable
                .as_mut()
                .is_some_and(|stable| stable.evict_reclaimable(client));
            if !reclaimed && !self.evict_candidate_reclaimable() {
                self.status = "Details incomplete: foreground memory is still retained.".into();
                return;
            }
        }
    }
    fn start_stable_if_ready(&mut self) {
        let (Some(screen), Some(display)) = (self.stable_screen, self.display) else {
            return;
        };
        if self.stable.is_some()
            || self.stable_refused
            || !self.bounds_done
            || !(self.prepared_console.is_some()
                || matches!(self.console, crate::console::Attachment::Ready(_)))
        {
            return;
        }
        let Some(client) = self.client.as_mut() else {
            return;
        };
        if !client.foreground_install_ready() {
            return;
        }
        self.viewport.fit(
            self.die
                .unwrap_or_else(|| rect([i32::MIN, i32::MIN, i32::MAX, i32::MAX])),
            screen,
        );
        let wanted = wire_rect(self.viewport.visible_bounds(screen));
        if let Ok(mut stable) = tiles::StableTiles::new(client, display, screen) {
            if stable
                .interest(
                    wanted,
                    self.viewport.scale(),
                    &self.visible_layers.query_layers(),
                )
                .is_ok()
            {
                self.wanted = Some(wanted);
                self.stable = Some(stable);
            } else {
                self.stable_refused = true;
                self.status = "Geometry unavailable: view exceeds admitted capacity.".into();
            }
        } else {
            self.stable_refused = true;
            self.status = "Geometry unavailable: insufficient admitted capacity.".into();
        }
    }
    fn drive_foreground_fair(&mut self) {
        let now = std::time::Instant::now();
        for turn in foreground_order(self.foreground_turn) {
            if self.client.as_ref().is_none_or(Client::foreground_busy) {
                break;
            }
            match turn {
                0 => {
                    if let Some(client) = &mut self.client {
                        self.events.drive(client, now);
                    }
                }
                1 => self.drive_refresh_status(now),
                2 => {
                    if let (Some(stable), Some(client)) = (&mut self.stable, &mut self.client)
                        && let Err(error) = stable.submit_next(client)
                        && error.kind != sc_view::error::ErrorKind::Busy
                    {
                        self.status = format!("Geometry incomplete: {error}");
                    }
                }
                3..=5 => self.drive_inspection(Some(turn - 3)),
                6 => self.drive_history_retry(),
                7 => {
                    if let (crate::console::Attachment::Ready(console), Some(client)) =
                        (&mut self.console, &mut self.client)
                    {
                        console.poll(client, self.display.map(|view| view.key));
                    }
                }
                _ => self.drive_refresh_actions(now),
            }
            if self.client.as_ref().is_some_and(Client::foreground_busy) {
                self.foreground_turn = (turn + 1) % 9;
                break;
            }
        }
    }
    fn route_consumers(
        &mut self,
        request: RequestId,
        reply: Result<ViewReply, sc_view::client::ClientError>,
    ) -> bool {
        self.route_observations(request, reply.clone())
            || self.route_history(request, reply.clone())
            || self.route_console(request, reply)
    }
    fn route_console(
        &mut self,
        request: RequestId,
        reply: Result<ViewReply, sc_view::client::ClientError>,
    ) -> bool {
        if let crate::console::Attachment::Ready(console) = &mut self.console
            && console.owns_request(request)
        {
            console.response(request, reply);
            if let Some(client) = &mut self.client {
                console.project_metrics(client);
                client.release_completed(request);
            }
            return true;
        }
        false
    }
    fn route_observations(
        &mut self,
        request: RequestId,
        reply: Result<ViewReply, sc_view::client::ClientError>,
    ) -> bool {
        let owned = self.events.owns(request);
        if !owned && !matches!(&reply, Ok(ViewReply::Observations(_))) {
            return false;
        }
        if let Some(client) = &mut self.client {
            self.events.response(client, request, reply);
            client.release_completed(request);
            if owned && client.foreground_pool_configured() {
                let _ = client.finish_tile_pooled(request);
            }
        }
        true
    }
    pub(crate) fn console_attachment(&mut self) -> &mut crate::console::Attachment {
        &mut self.console
    }
    pub(crate) fn prepare_console(&mut self) {
        if self.prepared_console.is_some()
            || !matches!(
                self.console,
                crate::console::Attachment::Initializing | crate::console::Attachment::Finishing
            )
        {
            return;
        }
        let (Some(client), Some(view)) = (
            &self.client,
            self.display.or_else(|| self.candidate_token()),
        ) else {
            return;
        };
        if !client.view_is_valid(&view) {
            return;
        }
        if let Ok(prepared) = crate::console::Console::prepare(client, view.key.session) {
            self.prepared_console = Some(prepared);
            if let Some(wake) = client.wake_notifier() {
                wake();
            }
        }
    }
    pub(crate) fn attach_console(&mut self, workers: &crate::SessionWorkers) {
        use crate::console::{Attachment, Console};
        if !matches!(
            self.console,
            Attachment::Initializing | Attachment::Finishing
        ) || self.disconnected
        {
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        let Some(key) = self
            .display
            .as_ref()
            .map(|display| display.key)
            .filter(|_| self.inspection_available())
        else {
            return;
        };
        if !workers.console_start_ready() {
            self.console = Attachment::Finishing;
            return;
        }
        if let Some(prepared) = self.prepared_console.take() {
            self.console = match prepared.start(workers) {
                Ok(console) => Attachment::Ready(console),
                Err((prepared, error)) if error.kind == sc_view::error::ErrorKind::Busy => {
                    self.prepared_console = Some(prepared);
                    Attachment::Finishing
                }
                Err(_) => Attachment::Unavailable,
            };
            return;
        }
        self.console = match Console::start(client, key.session, workers) {
            Ok(console) => Attachment::Ready(console),
            Err(error) if error.kind == sc_view::error::ErrorKind::Busy => Attachment::Finishing,
            Err(_) => Attachment::Unavailable,
        };
    }
    pub(crate) fn run_console_line(&mut self) {
        let displayed = self
            .inspection_available()
            .then(|| self.displayed_key())
            .flatten();
        if let (crate::console::Attachment::Ready(console), Some(client)) =
            (&mut self.console, &self.client)
        {
            if console.editor.as_str().trim().is_empty() {
                return;
            }
            let result = displayed.map_or_else(
                || {
                    Err(sc_view::error::ViewError::new(
                        sc_view::error::ErrorKind::StaleView,
                        "displayed identity is unavailable",
                    ))
                },
                |expected| console.submit_line(client, expected),
            );
            if let Err(error) = result {
                console.show_error(None, &error);
            }
        }
    }
    fn fail(&mut self, message: String) {
        self.clear_history();
        self.prepared_console = None;
        self.events.disconnected();
        if let crate::console::Attachment::Ready(console) = &mut self.console {
            console.connection_ended();
        }
        self.status = if self.scene.is_some() {
            format!("Stale / disconnected: {message}")
        } else {
            format!("Cannot open checkpoint: {message}")
        };
        if self.diagnostics.last() != Some(&message) {
            self.diagnostics.push(message);
        }
        self.disconnected = true;
        self.client = None;
        self.managed.stop();
    }
    fn apply(&mut self, id: RequestId, reply: ViewReply) {
        if let ViewReply::Hello(hello) = &reply {
            if let Err(error) = self.limits.negotiate(&hello.limits) {
                self.fail(error.to_string());
            }
            if let Some(client) = &self.client {
                self.events
                    .attach(client, hello.status, std::time::Instant::now());
            }
            self.observe(hello.status);
            return;
        }
        if self.stable.as_ref().is_some_and(|stable| stable.owns(id)) {
            let accepted = self.display.is_some_and(|display| {
                self.client
                    .as_ref()
                    .is_some_and(|client| client.accept(&display, id, &reply))
            });
            if !accepted || !matches!(reply, ViewReply::Tile(_)) {
                if let Some(stable) = &mut self.stable {
                    stable.failed(id);
                }
                drop(reply);
                if let Some(client) = &mut self.client {
                    let _ = client.finish_tile_pooled(id);
                }
                self.status = "Geometry incomplete: stale tile response.".into();
                return;
            }
            if let ViewReply::Tile(tile) = &reply
                && let (Some(stable), Some(client)) = (&mut self.stable, &mut self.client)
            {
                let accepted = stable.complete(
                    client,
                    id,
                    tile.clone(),
                    None,
                    Some((&mut self.cover, &mut self.scene)),
                );
                if self.scene.is_none() && self.cover.is_some() {
                    self.scene = accepted;
                    if self.scene.is_some() {
                        stable.mark_displayed();
                    }
                }
                let status = stable.status();
                self.refresh_geometry_text(status);
            }
            return;
        }
        if self.apply_refresh(id, &reply) {
            return;
        }
        if let ViewReply::Lease(lease) = &reply {
            if self.acquiring != Some(id) {
                return;
            }
            self.acquiring = None;
            self.clear_history();
            if let Some(client) = self.client.as_mut() {
                self.display = Some(client.begin_view((**lease).clone()));
                self.lease = Some((**lease).clone());
            }
            return;
        }
        // Scene and inspection retain their charged replies. Release the completed
        // cache clone even when this reply is stale or no longer selected.
        if matches!(
            reply,
            ViewReply::Tile(_) | ViewReply::Net(_) | ViewReply::Properties(_)
        ) && let Some(client) = self.client.as_mut()
        {
            client.release_completed(id);
        }
        let Some(display) = &self.display else { return };
        if !self
            .client
            .as_ref()
            .is_some_and(|client| client.accept(display, id, &reply))
        {
            return;
        }
        self.apply_display_reply(id, display.key, reply);
    }
    fn apply_display_reply(&mut self, id: RequestId, key: sc_view::ViewKey, reply: ViewReply) {
        match reply {
            ViewReply::Tile(tile) if self.bounds_request == Some(id) => {
                self.apply_bounds(&tile);
                if let Some(client) = self.client.as_mut() {
                    client.release_completed(id);
                }
            }
            ViewReply::Tile(tile) => {
                self.promote_tile(id, key, tile);
            }
            ViewReply::Properties(page)
                if self
                    .inspection
                    .wants_property(id, page.key, page.data.object) =>
            {
                self.inspection.property_request = None;
                self.inspection.properties = Some(page);
                self.inspection.refresh_bounds();
            }
            ViewReply::Net(page) => {
                self.inspection.accept_net(id, page);
            }
            ViewReply::Hierarchy(page) | ViewReply::Search(page)
                if self.inspection.rows_request == Some(id) =>
            {
                self.inspection.rows_request = None;
                self.inspection.rows = Some(page);
                self.inspection.refresh_bounds();
            }
            _ => {}
        }
    }
    fn apply_bounds(&mut self, tile: &sc_view::client::TileReply) {
        self.bounds_request = None;
        self.bounds_done = true;
        self.die = tile
            .records
            .iter()
            .find(|record| record.layer == LayerKind::Die)
            .map(|record| rect(record.coordinates));
        self.wanted = Some(self.die.map_or_else(domain, wire_rect));
        self.fit_pending = self.die.is_some();
        self.fit_target = None;
        if let Some(message) = self.design_fit_message() {
            self.status = message.into();
        }
    }
    #[must_use]
    pub fn design_fit_message(&self) -> Option<&'static str> {
        (self.bounds_done && self.die.is_none())
            .then_some("Fit design unavailable: checkpoint has no stored die bounds.")
    }
    fn promote_tile(
        &mut self,
        id: RequestId,
        key: sc_view::ViewKey,
        tile: sc_view::cache::ReplyHandle<sc_view::client::TileReply>,
    ) -> bool {
        if self.requested_layers != VisibleLayers::from_visibility(&self.visibility)
            || !self.tile_request.take(id)
        {
            return false;
        }
        let proof = ViewReply::Tile(tile.clone());
        match Scene::from_tile(key, tile) {
            Ok(scene) => {
                if self.scene.as_ref().is_some_and(|old| {
                    old.key() == scene.key()
                        && old.metadata().data.technology_layers
                            != scene.metadata().data.technology_layers
                }) {
                    self.status = "Geometry unavailable: inconsistent technology catalog.".into();
                    return false;
                }
                let metadata = scene.metadata();
                let status = if metadata.truncated {
                    "Ready · geometry truncated"
                } else if metadata.data.unavailable_layers.is_empty() {
                    "Ready · local checkpoint"
                } else {
                    "Ready · some layers unavailable"
                };
                self.scene = Some(scene);
                self.proof = Some((id, proof));
                self.refresh_geometry_text(status);
                if let Some(message) = self.design_fit_message() {
                    self.status.push_str(" · ");
                    self.status.push_str(message);
                }
                true
            }
            Err(error) => {
                self.fail(error.to_string());
                false
            }
        }
    }
    fn next_tile_query(&self, lease: &Lease) -> Option<TileQuery> {
        if !self.bounds_done
            || self.tile_request.0.is_some()
            || self.wanted == self.requested && self.requested_layers == self.visible_layers
        {
            return None;
        }
        Some(TileQuery {
            min_area: 0,
            bounds: sc_view::request::TileBounds::Clipped,
            lease: lease.lease,
            key: lease.key,
            rect: self.wanted?,
            lod: 3,
            layers: self.visible_layers.query_layers(),
            max_records: u32::try_from(self.limits.tile_records).unwrap_or(65536),
        })
    }
    fn drive(&mut self) {
        self.drive_inspection(None);
    }
    fn drive_inspection(&mut self, kind: Option<usize>) {
        if self.lease.is_none() {
            if self.is_live() {
                return;
            }
            if self.acquiring.is_none()
                && let Some(client) = self.client.as_mut()
                && let Ok(id) = client.submit(&Request::AcquireLatest(AcquireLatest {}))
            {
                self.acquiring = Some(id);
            }
            return;
        }
        let lease = self.lease.clone();
        let Some(lease) = lease else { return };
        if !self.bounds_done && self.bounds_request.is_none() {
            let query = Request::TileQuery(TileQuery {
                min_area: 0,
                bounds: sc_view::request::TileBounds::Clipped,
                lease: lease.lease,
                key: lease.key,
                rect: domain(),
                lod: 2,
                layers: vec![LayerKind::Die],
                max_records: 1,
            });
            self.bounds_request = self.submit(&query);
            return;
        }
        if self.stable_screen.is_some() && self.stable.is_none() {
            return;
        }
        if self.stable.is_none()
            && let Some(query) = self.next_tile_query(&lease)
        {
            let bounds = query.rect;
            if let Some(id) = self.submit(&Request::TileQuery(query)) {
                self.tile_request.replace(id);
                self.requested = Some(bounds);
                self.requested_layers = self.visible_layers;
            }
        }
        if kind.is_none_or(|kind| kind == 0)
            && self.inspection.need_rows
            && self.inspection.rows_request.is_none()
        {
            let limit = u32::try_from(self.limits.page_client_request).unwrap_or(256);
            let cursor = self.inspection.cursor.clone();
            let query = match &self.inspection.browse {
                Browse::Hierarchy(parent) => Request::HierarchyQuery(HierarchyQuery {
                    lease: lease.lease,
                    key: lease.key,
                    limit,
                    cursor,
                    parent: *parent,
                }),
                Browse::Search(text) => Request::SearchQuery(SearchQuery {
                    lease: lease.lease,
                    key: lease.key,
                    limit,
                    cursor,
                    text: text.clone(),
                }),
            };
            if let Some(id) = self.submit(&query) {
                self.inspection.rows_request = Some(id);
                self.inspection.need_rows = false;
            }
        }
        if kind.is_none_or(|kind| kind == 1)
            && self.inspection.need_properties
            && self.inspection.property_request.is_none()
            && let Some(object) = self.inspection.selected.first().map(|o| o.object)
        {
            let query = Request::PropertiesQuery(PropertiesQuery {
                lease: lease.lease,
                key: lease.key,
                limit: u32::try_from(self.limits.page_client_request).unwrap_or(256),
                cursor: self.inspection.property_cursor.clone(),
                object,
            });
            if let Some(id) = self.submit(&query) {
                self.inspection.property_request = Some(id);
                self.inspection.need_properties = false;
            }
        }
        self.drive_net_inspection(kind, &lease);
    }
    fn drive_net_inspection(&mut self, kind: Option<usize>, lease: &Lease) {
        if kind.is_none_or(|kind| kind == 2)
            && self.inspection.need_net
            && self.inspection.net_request.is_none()
            && let Some(net) = self.inspection.selected.first().map(|o| o.object)
        {
            let query = Request::NetQuery(NetQuery {
                lease: lease.lease,
                key: lease.key,
                limit: u32::try_from(self.limits.page_client_request).unwrap_or(256),
                cursor: self.inspection.net_cursor.clone(),
                net,
            });
            if let Some(id) = self.submit(&query) {
                self.inspection.net_request = Some(id);
                self.inspection.need_net = false;
            }
        }
    }
    fn submit(&mut self, request: &Request) -> Option<RequestId> {
        match self.client.as_mut()?.submit(request) {
            Ok(id) => Some(id),
            Err(error)
                if matches!(
                    error.kind,
                    sc_view::error::ErrorKind::Busy | sc_view::error::ErrorKind::ResourceExhausted
                ) =>
            {
                None
            }
            Err(error)
                if matches!(
                    error.kind,
                    sc_view::error::ErrorKind::LeaseExpired | sc_view::error::ErrorKind::StaleView
                ) =>
            {
                self.expire_display(error.to_string());
                None
            }
            Err(error) => {
                self.fail(error.to_string());
                None
            }
        }
    }
    pub(crate) fn geometry_incomplete(&self) -> bool {
        self.stable.as_ref().map_or_else(
            || {
                self.scene
                    .as_ref()
                    .is_some_and(|scene| scene.metadata().truncated)
            },
            |stable| stable.incomplete,
        )
    }
    fn refresh_geometry_text(&mut self, status: &str) {
        if self.is_live() {
            self.refresh_text();
        } else {
            self.status = status.into();
        }
    }
    pub fn request_view(&mut self, bounds: Rect) {
        if self.stable.is_some() && !self.inspection_available() {
            return;
        }
        self.refresh_visible_layers();
        let bounds = wire_rect(bounds);
        let previous_interest = self
            .stable
            .as_ref()
            .map(tiles::StableTiles::interest_generation);
        if let Some(stable) = &mut self.stable
            && stable
                .interest(
                    bounds,
                    self.viewport.scale(),
                    &self.visible_layers.query_layers(),
                )
                .is_err()
        {
            self.status = "Geometry incomplete: view exceeds admitted capacity.".into();
        }
        if let Some(stable) = &self.stable
            && stable.cover.is_some()
        {
            self.cover = stable.cover.clone();
            if stable.current_ready {
                let status = stable.status();
                self.refresh_geometry_text(status);
            }
        }
        if self.wanted == Some(bounds) {
            if previous_interest
                != self
                    .stable
                    .as_ref()
                    .map(tiles::StableTiles::interest_generation)
                && let Some(wake) = self.client.as_ref().and_then(Client::wake_notifier)
            {
                wake();
            }
            return;
        }
        self.wanted = Some(bounds);
        self.invalidate_candidate_viewport();
        if let Some(id) = self.tile_request.0.take() {
            self.requested = None;
            if let Some(client) = self.client.as_mut() {
                client.cancel(id);
            }
        }
        if let Some(wake) = self.client.as_ref().and_then(Client::wake_notifier) {
            wake();
        }
    }
    /// Synchronize public paint visibility with the next bounded viewport request.
    pub fn refresh_visible_layers(&mut self) {
        let layers = VisibleLayers::from_visibility(&self.visibility);
        if layers == self.visible_layers {
            return;
        }
        self.visible_layers = layers;
        if self.stable.is_some() && !self.inspection_available() {
            return;
        }
        if let (Some(stable), Some(wanted)) = (&mut self.stable, self.wanted)
            && stable
                .interest(wanted, self.viewport.scale(), &layers.query_layers())
                .is_err()
        {
            self.status = "Geometry incomplete: visible layers exceed admitted capacity.".into();
        }
        if let Some(stable) = &self.stable
            && stable.cover.is_some()
        {
            self.cover = stable.cover.clone();
            if stable.current_ready {
                let status = stable.status();
                self.refresh_geometry_text(status);
            }
        }
        self.requested = None;
        self.invalidate_candidate_viewport();
        if let Some(id) = self.tile_request.0.take()
            && let Some(client) = self.client.as_mut()
        {
            client.cancel(id);
        }
        if self.scene.is_some() && !self.disconnected && !self.live.expired {
            if self.is_live() {
                self.refresh_text();
            } else {
                self.status = "Loading visible geometry…".into();
            }
        }
        if let Some(wake) = self.client.as_ref().and_then(Client::wake_notifier) {
            wake();
        }
    }
    pub fn select(&mut self, objects: Vec<ObjectRef>) {
        if !self.inspection_available() {
            return;
        }
        let Some(display) = &self.display else { return };
        if let Some(id) = self.inspection.property_request
            && let Some(client) = self.client.as_mut()
        {
            client.cancel(id);
        }
        if let Some(id) = self.inspection.net_request
            && let Some(client) = self.client.as_mut()
        {
            client.cancel(id);
        }
        self.inspection.select(display.key, objects);
    }
    pub fn browse(&mut self, browse: Browse) {
        if !self.inspection_available() {
            return;
        }
        if let Some(id) = self.inspection.rows_request
            && let Some(client) = self.client.as_mut()
        {
            client.cancel(id);
        }
        self.inspection.browse(browse);
    }
    pub fn fit_design(&mut self) {
        self.fit_target = self.die;
        self.fit_pending = self.die.is_some();
        if !self.disconnected
            && let Some(message) = self.design_fit_message()
        {
            self.status = message.into();
        }
    }
    pub fn fit_selected(&mut self) {
        self.fit_target = self.inspection.full_bounds.map(rect);
        self.fit_pending = self.fit_target.is_some();
    }
}
