//! One charged journal page and its exact pending display authority.
use super::{DisplayRequest, Request, RequestId, Session, ViewReply};
use sc_view::{
    cache::ReplyHandle,
    client::ClientError,
    error::ErrorKind,
    request::HistoryQuery,
    response::{HistoryEntry, QueryResult},
};

pub(crate) type Page = ReplyHandle<QueryResult<Vec<HistoryEntry>>>;

#[derive(Default)]
pub(crate) struct History {
    pub result: Option<Result<Page, ClientError>>,
    pub source: Option<DisplayRequest>,
    pub pending: Option<(RequestId, DisplayRequest)>,
    pub completed: Option<RequestId>,
    pub refused: bool,
    retry: Option<bool>,
    retired: Option<RequestId>,
}
impl History {
    fn owns(&self, id: RequestId) -> bool {
        self.pending.is_some_and(|pending| pending.0 == id) || self.retired == Some(id)
    }
    fn invalidate(&mut self) {
        self.retired = self
            .pending
            .take()
            .map(|pending| pending.0)
            .or(self.retired);
        self.result = None;
        self.source = None;
        self.completed = None;
        self.refused = false;
        self.retry = None;
    }
    fn install(
        &mut self,
        id: RequestId,
        display: Option<DisplayRequest>,
        authorized: bool,
        result: Result<Page, ClientError>,
    ) -> bool {
        if !authorized
            || display.is_none()
            || self.source != display
            || self.pending != display.map(|display| (id, display))
        {
            return false;
        }
        self.pending = None;
        self.completed = Some(id);
        self.result = Some(result);
        self.refused = false;
        true
    }
}
impl Session {
    pub(super) fn drive_history_retry(&mut self) {
        if let Some(next) = self.history.retry {
            self.request_history(next);
        }
    }
    pub(super) fn history_connection_changed(&mut self) {
        self.clear_history();
        self.history = History::default();
    }
    pub(super) fn clear_history(&mut self) {
        if let Some((id, _)) = self.history.pending
            && let Some(client) = &mut self.client
        {
            client.cancel(id);
        }
        self.history.invalidate();
    }
    pub(crate) fn ensure_history(&mut self) {
        if self.history.source.is_some() && self.history.source != self.display {
            self.clear_history();
        }
        if let Some(next) = self.history.retry {
            self.request_history(next);
        } else if self.history.result.is_none()
            && self.history.pending.is_none()
            && !self.history.refused
        {
            self.request_history(false);
        }
    }
    pub(crate) fn request_history(&mut self, next: bool) {
        if !self.inspection_available() || self.history.pending.is_some() {
            return;
        }
        let Some(display) = self.display else { return };
        if self.history.source.is_some() && self.history.source != Some(display) {
            self.clear_history();
        }
        // Only this temporary caller-owned request clones the retained cursor.
        let cursor = if next {
            let Some(Ok(page)) = &self.history.result else {
                return;
            };
            let Some(cursor) = page.next.as_ref() else {
                return;
            };
            Some(cursor.clone())
        } else {
            None
        };
        let Ok(limit) = u32::try_from(self.limits.page_client_request) else {
            return;
        };
        let request = Request::HistoryQuery(HistoryQuery {
            lease: display.lease,
            key: display.key,
            limit,
            cursor,
        });
        let Some(client) = &mut self.client else {
            return;
        };
        match client.submit_view(&display, &request) {
            Ok(id) => {
                self.history.source = Some(display);
                self.history.pending = Some((id, display));
                self.history.refused = false;
                self.history.retry = None;
            }
            Err(error) if matches!(error.kind, ErrorKind::LeaseExpired | ErrorKind::StaleView) => {
                self.expire_display("History publication is stale or expired.".into());
            }
            Err(error) if error.kind == ErrorKind::Busy => {
                self.history.retry = Some(next);
                self.history.refused = false;
            }
            Err(_) => {
                self.history.retry = None;
                self.history.refused = true;
            }
        }
    }
    pub(super) fn route_history(
        &mut self,
        id: RequestId,
        reply: Result<ViewReply, ClientError>,
    ) -> bool {
        let routed = match &reply {
            Ok(reply) => matches!(reply, ViewReply::History(_)),
            Err(_) => self.history.owns(id),
        };
        if !routed {
            return false;
        }
        let authorized = self.display.is_some_and(|display| {
            self.inspection_available()
                && self.client.as_ref().is_some_and(|client| match &reply {
                    Ok(reply) => client.accept(&display, id, reply),
                    Err(error) => client.accept_error(&display, id, error),
                })
        });
        // Even a late success releases the completed cache clone.
        if let Some(client) = &mut self.client {
            client.release_completed(id);
        }
        match reply {
            Ok(ViewReply::History(page)) => {
                self.history.install(id, self.display, authorized, Ok(page));
            }
            Err(error)
                if authorized
                    && matches!(error.kind, ErrorKind::LeaseExpired | ErrorKind::StaleView) =>
            {
                self.expire_display("History publication is stale or expired.".into());
            }
            Err(error) => {
                self.history
                    .install(id, self.display, authorized, Err(error));
            }
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support;
    use super::*;
    use sc_craft_adapter::docking::PanelContent as _;
    use sc_view::{
        client::ResponseDecoder,
        frame::{Frame, FrameKind, encode_frame},
        limits::Limits,
    };
    use serde_json::{Value, json};

    fn decode(result: Value) -> Result<ViewReply, ClientError> {
        let limits = Limits::default();
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder
            .expect(
                RequestId(2),
                &Request::HistoryQuery(HistoryQuery {
                    lease: sc_view::LeaseId(1),
                    key: test_support::key(),
                    limit: 2,
                    cursor: None,
                }),
            )
            .unwrap();
        let mut envelope = json!({"jsonrpc":"2.0","id":"2"});
        if result.get("error").is_some() {
            envelope["error"] = result["error"].clone();
        } else {
            envelope["result"] = result;
        }
        let wire = encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 2,
                payload: serde_json::to_vec(&envelope).unwrap(),
            },
            &limits,
        )
        .unwrap();
        decoder.feed(&wire).unwrap().pop().unwrap().1
    }
    fn page(label: &str, next: bool) -> Page {
        let ViewReply::History(page)=decode(json!({
            "key":test_support::key(),
            "data":[{"label":label,"epoch":1,"applied":true},{"label":"second","epoch":2,"applied":false}],
            "next":if next {json!("continuation")} else {Value::Null},"truncated":next,
        })).unwrap() else {panic!("history page")};
        page
    }
    fn unavailable() -> ClientError {
        decode(json!({"error":{"code":-32008,"message":"history metadata was not captured",
            "data":{"kind":"unavailable","message":"history metadata was not captured","session":null,"key":null,"retry":null}}})).unwrap_err()
    }
    fn seed(session: &mut Session) {
        let display = session.display.unwrap();
        session.history.source = Some(display);
        session.history.pending = Some((RequestId(2), display));
        assert!(session.history.install(
            RequestId(2),
            Some(display),
            true,
            Ok(page("incumbent", true))
        ));
    }
    fn incumbent(session: &Session) {
        let Some(Ok(page)) = &session.history.result else {
            panic!("incumbent page lost")
        };
        assert_eq!(
            (
                page.data[0].label.as_str(),
                page.data[0].epoch,
                page.data[0].applied
            ),
            ("incumbent", 1, true)
        );
        assert_eq!(page.next.as_ref().unwrap().0, "continuation");
        assert_eq!(session.history.completed, Some(RequestId(2)));
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one incumbent page checks all authority failures before the valid replacement"
    )]
    fn history_incumbent_survives_wrong_request_connection_display_and_same_key_lease() {
        let mut session = test_support::connected_session();
        let display = session.display.unwrap();
        session.inspection.full_bounds = Some([10, 10, 20, 20]);
        session.fit_target = Some(super::super::rect([10, 10, 20, 20]));
        session.inspection.selected = vec![sc_view::ObjectRef {
            key: display.key,
            object: sc_view::ObjectId {
                kind: sc_view::ObjectKind::Instance,
                raw: 0,
            },
        }];
        let selection = session.inspection.selected.clone();
        let bounds = session.inspection.full_bounds;
        let fit = session.fit_target;
        let geometry = session.scene.as_ref().unwrap().records().to_vec();
        seed(&mut session);
        session.history.pending = Some((RequestId(3), display));
        let mut cases = vec![
            (RequestId(4), Some(display), true),
            (
                RequestId(3),
                Some(DisplayRequest {
                    connection: display.connection + 1,
                    ..display
                }),
                true,
            ),
            (
                RequestId(3),
                Some(DisplayRequest {
                    generation: display.generation + 1,
                    ..display
                }),
                true,
            ),
            (
                RequestId(3),
                Some(DisplayRequest {
                    lease: sc_view::LeaseId(2),
                    ..display
                }),
                true,
            ),
            (RequestId(3), None, true),
            (RequestId(3), Some(display), false),
        ];
        for field in 0..5 {
            let mut key = display.key;
            match field {
                0 => key.session = sc_view::SessionId([9; 16]),
                1 => key.design += 1,
                2 => key.generation += 1,
                3 => key.epoch += 1,
                _ => key.revision += 1,
            }
            cases.push((RequestId(3), Some(DisplayRequest { key, ..display }), true));
        }
        for (id, current, authorized) in cases {
            assert!(
                !session
                    .history
                    .install(id, current, authorized, Ok(page("late", false)))
            );
            incumbent(&session);
            assert_eq!(session.history.source, Some(display));
            assert_eq!(session.history.pending, Some((RequestId(3), display)));
            assert_eq!(session.inspection.selected, selection);
            assert_eq!(session.inspection.full_bounds, bounds);
            assert_eq!(session.fit_target, fit);
            assert_eq!(session.scene.as_ref().unwrap().records(), geometry);
        }
        assert!(
            !session
                .history
                .install(RequestId(3), Some(display), false, Err(unavailable()))
        );
        incumbent(&session);
        session.history.pending = Some((RequestId(4), display));
        assert!(!session.history.install(
            RequestId(3),
            Some(display),
            true,
            Ok(page("superseded", false))
        ));
        incumbent(&session);
        assert!(session.history.install(
            RequestId(4),
            Some(display),
            true,
            Ok(page("replacement", false))
        ));
        assert_eq!(session.history.completed, Some(RequestId(4)));
        assert!(session.history.pending.is_none());
        assert_eq!(
            session
                .history
                .result
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .data[0]
                .label,
            "replacement"
        );
    }
    #[test]
    fn history_invalidation_drops_page_and_late_success_without_geometry_changes() {
        let mut session = test_support::live_status_session();
        seed(&mut session);
        let display = session.display;
        let scene = session.scene.as_ref().unwrap().records().to_vec();
        session.live.continuous = false;
        incumbent(&session);
        session.history.pending = Some((RequestId(3), display.unwrap()));
        session.clear_history();
        assert!(session.history.result.is_none() && session.history.pending.is_none());
        assert!(session.route_history(RequestId(3), Ok(ViewReply::History(page("late", false)))));
        assert!(session.history.result.is_none());
        assert_eq!(session.display, display);
        assert_eq!(session.scene.as_ref().unwrap().records(), scene);
        seed(&mut session);
        session.expire_display("test expiry".into());
        assert!(session.history.result.is_none());
        let selection = session.inspection.selected.clone();
        let bounds = session.inspection.full_bounds;
        let fit = session.fit_target;
        assert!(
            session.route_history(RequestId(2), Ok(ViewReply::History(page("expired", false))))
        );
        assert!(session.history.result.is_none());
        assert_eq!(session.inspection.selected, selection);
        assert_eq!(session.inspection.full_bounds, bounds);
        assert_eq!(session.fit_target, fit);
        assert_eq!(session.scene.as_ref().unwrap().records(), scene);
        seed(&mut session);
        session.disconnect();
        assert!(session.history.result.is_none());
    }
    #[test]
    fn history_retired_request_id_does_not_claim_unrelated_success() {
        let mut session = test_support::connected_session();
        seed(&mut session);
        let display = session.display.unwrap();
        session.history.pending = Some((RequestId(3), display));
        session.clear_history();
        let geometry = session.scene.as_ref().unwrap().records().to_vec();
        assert!(session.history.result.is_none());
        assert!(
            !session.route_history(
                RequestId(3),
                Ok(ViewReply::Tile(test_support::reply(
                    [10, 10, 20, 20],
                    false
                ))),
            ),
            "retired History ID swallowed another response family"
        );
        assert!(session.history.result.is_none());
        assert_eq!(session.scene.as_ref().unwrap().records(), geometry);
    }
    #[test]
    fn history_connection_boundary_rejects_reused_error_ids() {
        let mut session = test_support::connected_session();
        seed(&mut session);
        let display = session.display.unwrap();
        session.history.pending = Some((RequestId(3), display));
        session.clear_history();
        let geometry = session.scene.as_ref().unwrap().records().to_vec();
        session.display = Some(DisplayRequest {
            connection: display.connection + 1,
            ..display
        });
        session.history_connection_changed();
        assert!(session.history.result.is_none());
        assert!(
            !session.route_history(RequestId(3), Err(unavailable())),
            "new connection's unrelated error was intercepted by retired History"
        );
        assert!(session.history.result.is_none());
        assert_eq!(session.scene.as_ref().unwrap().records(), geometry);
    }
    fn paint(session: &mut Session, width: f32, dark: bool) -> Vec<String> {
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        ctx.set_visuals(if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });
        let mut model = crate::model::Model::default();
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 700.0),
                )),
                ..Default::default()
            },
            |ui| {
                crate::panels::Panels {
                    model: &mut model,
                    diagnostics: &[],
                    local: Some(session),
                }
                .body(ui, &sc_craft_adapter::docking::Panel::History);
            },
        );
        let mut text = vec![];
        for shape in &output.shapes {
            collect(&shape.shape, &mut text);
        }
        output.drop_without_applying_deltas();
        text
    }
    #[test]
    fn history_panel_paints_real_rows_modes_empty_and_unavailable() {
        let mut session = test_support::connected_session();
        seed(&mut session);
        let labels = paint(&mut session, 1440.0, true);
        for expected in [
            "Current-publication journal history",
            "Checkpoint inspection is read-only.",
            "Source epoch",
            "State",
            "Commit label",
            "incumbent",
            "second",
            "1",
            "2",
            "Applied",
            "Redo tail",
            "More journal rows are available.",
        ] {
            assert!(
                labels.iter().any(|text| text == expected),
                "missing {expected:?}: {labels:?}"
            );
        }
        // Closing and reopening the panel does not create a second page or polling lane.
        incumbent(&session);
        paint(&mut session, 900.0, false);
        incumbent(&session);
        session.mode = super::super::LocalMode::Live {
            command_run: "test-history-work".into(),
        };
        assert!(
            paint(&mut session, 900.0, false)
                .iter()
                .any(|text| text == "Live session: metadata for the displayed publication.")
        );
        let ViewReply::History(empty) =
            decode(json!({"key":test_support::key(),"data":[],"next":null,"truncated":false}))
                .unwrap()
        else {
            panic!("empty")
        };
        session.history.result = Some(Ok(empty));
        assert!(
            paint(&mut session, 900.0, true)
                .iter()
                .any(|text| text == "The captured journal is empty.")
        );
        session.history.result = Some(Err(unavailable()));
        let labels = paint(&mut session, 900.0, true);
        assert!(
            labels
                .iter()
                .any(|text| text == "history metadata was not captured")
        );
        assert!(
            !labels
                .iter()
                .any(|text| text == "The captured journal is empty.")
        );
    }
    #[test]
    fn history_actual_toolkit_input_is_bounded_and_escaped_in_both_themes() {
        let source = format!("{}abcd", "\n\u{202e}é".repeat(682));
        assert_eq!(source.len(), 4096);
        for width in [1440.0, 280.0] {
            for dark in [true, false] {
                let mut session = test_support::connected_session();
                seed(&mut session);
                session.history.result = Some(Ok(page(&source, false)));
                let labels = paint(&mut session, width, dark);
                assert!(
                    labels
                        .iter()
                        .any(|text| text.starts_with("\\n") && text.contains('…')),
                    "{labels:?}"
                );
                for text in &labels {
                    assert!(
                        !text.contains('\u{202e}') && !text.contains('\n'),
                        "unescaped input {text:?}"
                    );
                    assert!(
                        text.len() <= 2000,
                        "full label reached egui: {} bytes",
                        text.len()
                    );
                    if text.starts_with("\\n") && width < 300.0 {
                        assert!(text.len() <= 400, "narrow input was not width-derived");
                    }
                }
                assert_eq!(
                    session
                        .history
                        .result
                        .as_ref()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .data[0]
                        .label,
                    source
                );
            }
        }
    }
    #[test]
    #[ignore = "requires explicit source checkpoint and matching current companion"]
    fn local_history_source_session_preserves_geometry_and_one_page_ownership() {
        use std::time::{Duration, Instant};
        let checkpoint: std::path::PathBuf = std::env::var_os("SC_UI_LIVE_CHECKPOINT")
            .expect("explicit source checkpoint")
            .into();
        let executable = std::env::var_os("SC_UI_LIVE_SC").expect("explicit matching companion");
        let before = std::fs::read(&checkpoint).unwrap();
        crate::with_local_shutdown(|workers| {
            let mut session =
                Session::open_tracked(checkpoint.clone(), Some(executable.into()), &workers)
                    .unwrap();
            let wait = |session: &mut Session, history: bool| {
                let until = Instant::now() + Duration::from_secs(20);
                loop {
                    session.poll();
                    assert!(!session.disconnected, "{}", session.status);
                    if session.ready()
                        && (!history
                            || session.history.result.is_some()
                                && session.history.pending.is_none())
                        && session.events.pending().is_none()
                    {
                        break;
                    }
                    assert!(Instant::now() < until, "{}", session.status);
                    std::thread::sleep(Duration::from_millis(1));
                }
            };
            wait(&mut session, false);
            let display = session.display;
            let geometry = session.scene.as_ref().unwrap().records().to_vec();
            let bounds = session.inspection.full_bounds;
            let fit = session.fit_target;
            let selection = session.inspection.selected.clone();
            session.limits.page_client_request = 1;
            let baseline = session.client.as_ref().unwrap().retained_bytes();
            session.request_history(false);
            wait(&mut session, true);
            let Some(Ok(page)) = &session.history.result else {
                panic!("source history unavailable")
            };
            assert!(
                page.data.is_empty(),
                "imported source checkpoint must report its truthful empty journal"
            );
            assert!(page.next.is_none() && !page.truncated);
            let first = session.history.completed.unwrap();
            assert!(session.client.as_ref().unwrap().cached(first).is_none());
            let retained = session.client.as_ref().unwrap().retained_bytes();
            assert!(retained > baseline);
            for _ in 0..3 {
                session.request_history(false);
                assert!(
                    session.history.result.is_some(),
                    "pending refresh dropped incumbent"
                );
                wait(&mut session, true);
                assert_eq!(session.client.as_ref().unwrap().retained_bytes(), retained);
                assert!(
                    session
                        .client
                        .as_ref()
                        .unwrap()
                        .cached(session.history.completed.unwrap())
                        .is_none()
                );
            }
            assert_eq!(session.display, display);
            assert_eq!(session.scene.as_ref().unwrap().records(), geometry);
            assert_eq!(session.inspection.full_bounds, bounds);
            assert_eq!(session.fit_target, fit);
            assert_eq!(session.inspection.selected, selection);
            session.clear_history();
            assert_eq!(session.client.as_ref().unwrap().retained_bytes(), baseline);
        });
        assert_eq!(std::fs::read(checkpoint).unwrap(), before);
    }
}
