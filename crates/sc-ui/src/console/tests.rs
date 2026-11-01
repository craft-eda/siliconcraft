use super::*;
use std::sync::{Condvar, Mutex};
pub(crate) fn editor_backing(console: &Console) -> (*const u8, usize) {
    (
        console.editor.buffer.as_slice().as_ptr(),
        console.editor.buffer.capacity(),
    )
}
pub(crate) fn sync_no_new_completion(console: &mut Console, client: &Client, key: ViewKey) {
    console.presentation = Presentation::Fixed("before refusal");
    let before = client.retained_bytes();
    console.show_error(
        None,
        &error(ErrorKind::Busy, "a console operation is already active"),
    );
    assert_eq!(
        client.retained_bytes(),
        before,
        "a synchronous refusal allocated another maximum completion"
    );
    assert!(matches!(
        console.presentation,
        Presentation::LocalError {
            kind: ErrorKind::Busy,
            ..
        }
    ));
    let baseline = client.retained_bytes();
    let buffer = client.reserve_caller_buffer(console.capacity).unwrap();
    let backing = buffer.as_slice().as_ptr();
    let limit = client.negotiated_limits().unwrap().cache_bytes;
    let blocker = client
        .reserve_caller_bytes(limit - client.retained_bytes())
        .unwrap();
    let expected = ViewError {
        kind: ErrorKind::Busy,
        message: "exact α failure".into(),
        session: Some(console.session),
        key: Some(key),
        retry: Some(sc_view::error::Retry {
            retryable: false,
            after_ms: Some(37),
        }),
    };
    console.show_error(Some(buffer), &expected);
    let Presentation::Text(text) = &console.presentation else {
        panic!("existing completion was not reused")
    };
    assert_eq!(text.buffer.as_slice().as_ptr(), backing);
    assert!(
        text.as_str()
            .contains("Busy (-32007)\nexact α failure\nsession: Some(")
    );
    assert_eq!(
        text.as_str(),
        format!(
            "Console local Busy (-32007)\nexact α failure\nsession: {:?}\nkey: {:?}\nretry: {:?}",
            expected.session, expected.key, expected.retry
        )
    );
    assert_eq!(client.retained_bytes(), limit);
    console.presentation = Presentation::Fixed("done");
    drop(blocker);
    assert_eq!(client.retained_bytes(), baseline);
    let buffer = client.reserve_caller_buffer(console.capacity).unwrap();
    console.show_error(
        Some(buffer),
        &error(ErrorKind::Busy, &"α".repeat(console.capacity / 2)),
    );
    assert!(matches!(
        console.presentation,
        Presentation::LocalError {
            kind: ErrorKind::Busy,
            ..
        }
    ));
    assert_eq!(
        client.retained_bytes(),
        baseline,
        "partial error output retained its backing"
    );
    for kind in [
        ErrorKind::Busy,
        ErrorKind::StaleView,
        ErrorKind::ResourceExhausted,
    ] {
        let expected = ViewError {
            kind,
            ..expected.clone()
        };
        console.show_error(None, &expected);
        assert!(
            matches!(&console.presentation,Presentation::LocalError{kind:actual,session,key,retry,..} if *actual==kind&&*session==expected.session&&*key==expected.key&&*retry==expected.retry)
        );
        assert_eq!(client.retained_bytes(), baseline);
    }
}

#[derive(Default)]
pub(crate) struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
    panic: bool,
}
impl Gate {
    pub(super) fn enter(&self) {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.changed.notify_all();
        while !state.1 {
            state = self.changed.wait(state).unwrap();
        }
        drop(state);
        assert!(
            !self.panic,
            "test-only parser panic payload must never be retained"
        );
    }
    pub(crate) fn wait_entered(&self) {
        let mut state = self.state.lock().unwrap();
        while !state.0 {
            state = self.changed.wait(state).unwrap();
        }
    }
    pub(crate) fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}
pub(crate) struct HeldGate(Arc<Gate>);
impl std::ops::Deref for HeldGate {
    type Target = Gate;
    fn deref(&self) -> &Gate {
        &self.0
    }
}
impl Drop for HeldGate {
    fn drop(&mut self) {
        self.0.release();
    }
}
pub(crate) fn hold(console: &Console, panic: bool) -> HeldGate {
    let gate = Arc::new(Gate {
        panic,
        ..Default::default()
    });
    *console.mailbox.gate.lock().unwrap() = Some(gate.clone());
    HeldGate(gate)
}
pub(crate) fn retention_bytes(console: &Console) -> u64 {
    EditorRetention::bytes(console.capacity).unwrap()
}
#[repr(C, align(2))]
struct PinnedArcInner<T> {
    strong: std::sync::atomic::AtomicUsize,
    weak: std::sync::atomic::AtomicUsize,
    data: T,
}
pub(crate) fn start_owner_bytes(capacity: usize) -> (u64, u64) {
    let stop = std::mem::size_of::<PinnedArcInner<std::sync::atomic::AtomicBool>>()
        + std::mem::size_of::<PinnedArcInner<CallerCredit>>();
    let toolkit = capacity
        + 3 * 4000
        + std::mem::size_of::<egui::text_edit::TextEditState>()
        + std::mem::size_of::<PinnedArcInner<egui::mutex::Mutex<EditorUndoer>>>();
    (
        (capacity + toolkit + std::mem::size_of::<PinnedArcInner<Mailbox>>() + stop) as u64,
        stop as u64,
    )
}
fn decoded_page(
    session: SessionId,
    ids: &[&str],
    next: Option<&str>,
) -> ReplyHandle<RegistryListResponse> {
    decoded_page_summary(session, ids, next, 0)
}
fn decoded_page_summary(
    session: SessionId,
    ids: &[&str],
    next: Option<&str>,
    summary_bytes: usize,
) -> ReplyHandle<RegistryListResponse> {
    use sc_view::{
        client::ResponseDecoder,
        frame::{Frame, FrameKind, encode_frame},
        limits::Limits,
    };
    let limits = Limits::default();
    let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
    decoder
        .expect(
            RequestId(2),
            &Request::RegistryList(RegistryList {
                session,
                limit: 256,
                cursor: None,
            }),
        )
        .unwrap();
    let commands=ids.iter().map(|id|serde_json::json!({"registry_id":id,"summary":if summary_bytes==0{format!("summary {id}")}else{"s".repeat(summary_bytes)},"kind":"query","undoable":false,"cancellable":false})).collect::<Vec<_>>();
    let payload=serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":{"session":session,"commands":commands,"next":next}})).unwrap();
    let frame = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 2,
            payload,
        },
        &limits,
    )
    .unwrap();
    let ViewReply::RegistryList(page) = decoder.feed(&frame).unwrap().pop().unwrap().1.unwrap()
    else {
        panic!("decoded page")
    };
    page
}
#[allow(
    clippy::too_many_lines,
    reason = "one table-driven construction/admission/drop witness uses the same client budget"
)]
pub(crate) fn verify_directory_admission(console: &mut Console, client: &mut Client, key: ViewKey) {
    assert!(console.editor.set("db.stats α"));
    for spare in [0, console.capacity as u64] {
        let used = client.retained_bytes();
        let limit = client.negotiated_limits().unwrap().cache_bytes;
        let blocker = client.reserve_caller_bytes(limit - used - spare).unwrap();
        let held = client.retained_bytes();
        let refusal = console.submit_line(client, key).unwrap_err();
        assert_eq!(refusal.kind.code(), -32004);
        assert_eq!(refusal.message, "client cache_bytes exhausted");
        assert_eq!(console.editor.as_str(), "db.stats α");
        assert!(!console.occupied());
        assert_eq!(
            client.retained_bytes(),
            held,
            "failed replacement/completion admission retained a new owner"
        );
        drop(blocker);
    }
    assert!(console.editor.set(""));
    let baseline = client.retained_bytes();
    let mut catalog = Catalog::new();
    catalog
        .append(
            client,
            key.session,
            decoded_page(key.session, &["a.first"], Some("next")),
        )
        .unwrap();
    assert!(!catalog.complete);
    assert_eq!(catalog.ids().collect::<Vec<_>>(), ["a.first"]);
    assert_eq!(catalog.rows.capacity(), 1);
    assert_eq!(catalog.pages.capacity(), 1);
    let first = client.retained_bytes();
    catalog
        .append(
            client,
            key.session,
            decoded_page(key.session, &["new.synthetic", "z.last"], None),
        )
        .unwrap();
    assert!(catalog.complete);
    assert_eq!(
        catalog.ids().collect::<Vec<_>>(),
        ["a.first", "new.synthetic", "z.last"]
    );
    assert_eq!(catalog.rows.capacity(), 3);
    assert_eq!(catalog.pages.capacity(), 2);
    assert_eq!(
        catalog.command(1).registry_id.as_ptr(),
        catalog.pages[1].commands[0].registry_id.as_ptr()
    );
    assert!(client.retained_bytes() > first);
    drop(catalog);
    assert_eq!(client.retained_bytes(), baseline);
    for (session, ids, next, message) in [
        (
            key.session,
            vec!["a.first"],
            None,
            "console catalog IDs are not unique and ascending",
        ),
        (
            key.session,
            vec!["z.last", "b.bad"],
            None,
            "console catalog IDs are not unique and ascending",
        ),
        (
            SessionId([8; 16]),
            vec!["z.last"],
            None,
            "console catalog session mismatch",
        ),
        (
            key.session,
            vec!["z.last"],
            Some("next"),
            "console catalog cursor made no progress",
        ),
        (
            key.session,
            vec![],
            Some("different"),
            "console catalog cursor made no progress",
        ),
    ] {
        let mut catalog = Catalog::new();
        catalog
            .append(
                client,
                key.session,
                decoded_page(key.session, &["a.first"], Some("next")),
            )
            .unwrap();
        let error = catalog
            .append(client, key.session, decoded_page(session, &ids, next))
            .unwrap_err();
        assert_eq!(error.message, message);
        drop(catalog);
        assert_eq!(client.retained_bytes(), baseline);
    }
    console.catalog = None;
    console.building = Some(Catalog::new());
    console
        .building
        .as_mut()
        .unwrap()
        .append(
            client,
            key.session,
            decoded_page(key.session, &["a.first"], Some("next")),
        )
        .unwrap();
    let retained = client.retained_bytes();
    let limit = client.negotiated_limits().unwrap().cache_bytes;
    let blocker = client.reserve_caller_bytes(limit - retained - 1).unwrap();
    console.discovery = Some(RequestId(u64::MAX));
    console.response(
        RequestId(u64::MAX),
        Ok(ViewReply::RegistryList(decoded_page(
            key.session,
            &["z.last"],
            None,
        ))),
    );
    console.poll(client, Some(key));
    assert!(!console.available());
    assert!(console.catalog_failed);
    assert!(console.building.is_none());
    assert!(console.discovery.is_none());
    assert!(matches!(
        console.presentation,
        Presentation::LocalError {
            kind: ErrorKind::ResourceExhausted,
            identity: None,
            request: None,
            ..
        }
    ));
    drop(blocker);
    let after = client.retained_bytes();
    console.poll(client, Some(key));
    assert_eq!(client.retained_bytes(), after);
    assert!(console.discovery.is_none());
}
#[allow(
    clippy::disallowed_methods,
    reason = "test deadline bounds actual worker completion outside design results"
)]
pub(crate) fn wait_selected(console: &Console) -> (Identity, usize) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if let Stage::Selected(job, index, _) = &*console.mailbox.stage.lock().unwrap() {
            return (job.identity, *index);
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}
pub(crate) fn correlate_description(console: &mut Console) -> (RequestId, Identity, usize) {
    let (request, identity, index, _) = console.description.unwrap();
    assert_eq!(console.active, Some(identity));
    assert!(console.owns_request(request));
    let unrelated = RequestId(request.0 + 1000);
    console.response(
        unrelated,
        Ok(ViewReply::RegistryList(decoded_page(
            identity.expected.session,
            &["z.last"],
            None,
        ))),
    );
    assert_eq!(
        console
            .description
            .map(|(request, identity, index, _)| (request, identity, index)),
        Some((request, identity, index))
    );
    assert!(console.description_reply.is_none());
    (request, identity, index)
}
pub(crate) fn assert_late_description_dropped(
    console: &mut Console,
    request: RequestId,
    identity: Identity,
) {
    assert!(!console.owns_request(request));
    console.response(
        request,
        Ok(ViewReply::RegistryList(decoded_page(
            identity.expected.session,
            &["z.last"],
            None,
        ))),
    );
    assert!(console.description_reply.is_none());
    assert!(console.terminal.is_none());
}
pub(crate) fn terminal_request(console: &Console) -> Option<RequestId> {
    console.terminal.map(|(request, _)| request)
}
pub(crate) fn install_metrics_terminal(console: &mut Console, key: ViewKey, metrics: &str) {
    install_terminal(console, key, metrics_terminal(key, metrics));
}
pub(crate) fn install_terminal(
    console: &mut Console,
    key: ViewKey,
    result: ReplyHandle<RawCommandResponse>,
) {
    let request = RequestId(900);
    let identity = Identity {
        incarnation: console.incarnation,
        operation: 81,
        expected: key,
    };
    console.terminal = Some((request, identity));
    console.active = Some(identity);
    console.response(request, Ok(ViewReply::Command(result)));
}
pub(crate) fn metrics_terminal(key: ViewKey, metrics: &str) -> ReplyHandle<RawCommandResponse> {
    metrics_report_terminal(
        key,
        &format!(
            r#"{{"availability":"available","data":{{"output":null,"diagnostics":[],"metrics":{metrics}}}}}"#
        ),
    )
}
pub(crate) fn metrics_report_terminal(
    key: ViewKey,
    report: &str,
) -> ReplyHandle<RawCommandResponse> {
    use sc_view::{
        client::ResponseDecoder,
        frame::{Frame, FrameKind, encode_frame},
        limits::Limits,
        request::CommandRequest,
    };
    let limits = Limits::default();
    let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
    decoder
        .expect(
            RequestId(900),
            &Request::CommandRequest(CommandRequest {
                expected: key,
                registry_id: "place.check".into(),
                params: serde_json::json!({}),
                knob_overrides: std::collections::BTreeMap::default(),
            }),
        )
        .unwrap();
    let payload = format!(r#"{{"jsonrpc":"2.0","id":"900","result":{{"key":null,"command_state":null,"outcome":"rejected","recovery":"not_needed","readiness":"unavailable","publication":"detached","report":{report}}}}}"#).into_bytes();
    let frame = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 900,
            payload,
        },
        &limits,
    )
    .unwrap();
    let ViewReply::Command(raw) = decoder.feed(&frame).unwrap().pop().unwrap().1.unwrap() else {
        panic!("validated terminal")
    };
    raw
}
#[allow(
    clippy::too_many_lines,
    reason = "one ordered final-terminal lifetime and admission witness shares its baseline"
)]
pub(crate) fn metrics_lifetimes(console: &mut Console, client: &mut Client, key: ViewKey) {
    use sc_view::{
        client::ResponseDecoder,
        frame::{Frame, FrameKind, encode_frame},
        limits::Limits,
    };
    const RAW: &str =
        r#"[{"step":"s","seq":9,"iter":null,"name":"owned","value":1.0000000000000002}]"#;
    console.presentation = Presentation::Fixed("baseline");
    let baseline = client.retained_bytes();
    let blocker = client
        .reserve_caller_bytes(client.negotiated_limits().unwrap().cache_bytes - baseline)
        .unwrap();
    install_metrics_terminal(console, key, RAW);
    console.project_metrics(client);
    let Presentation::Terminal {
        result,
        metrics: crate::metrics::State::Unavailable,
        ..
    } = &console.presentation
    else {
        panic!("only table must be refused")
    };
    assert_eq!(result.raw_metrics(), Some(RAW));
    assert!(result.raw_report().contains("1.0000000000000002"));
    drop(blocker);
    console.project_metrics(client);
    assert!(matches!(
        console.presentation,
        Presentation::Terminal {
            metrics: crate::metrics::State::Unavailable,
            ..
        }
    ));
    assert_eq!(client.retained_bytes(), baseline);
    install_metrics_terminal(console, key, RAW);
    console.project_metrics(client);
    let charged = client.retained_bytes();
    assert!(charged > baseline);
    let Presentation::Terminal {
        identity: old,
        metrics: crate::metrics::State::Available(projection),
        ..
    } = &console.presentation
    else {
        panic!("projected terminal")
    };
    let old = *old;
    let arena = projection.view(RAW).arena.as_ptr();
    for _ in 0..10 {
        console.project_metrics(client);
    }
    assert_eq!(client.retained_bytes(), charged);
    console.response(
        RequestId(901),
        Ok(ViewReply::Command(metrics_terminal(key, "[]"))),
    );
    assert!(
        matches!(&console.presentation,Presentation::Terminal {identity, metrics:crate::metrics::State::Available(projection),..} if *identity==old && projection.view(RAW).arena.as_ptr()==arena)
    );
    let gate = hold(console, false);
    assert!(console.editor.set("help"));
    console.submit_line(client, key).unwrap();
    gate.wait_entered();
    assert!(console.active.is_some_and(|active| active != old));
    assert!(
        matches!(&console.presentation,Presentation::Terminal {identity,metrics:crate::metrics::State::Available(projection),..} if *identity==old && projection.view(RAW).arena.as_ptr()==arena)
    );
    gate.release();
    wait_done(console);
    poll_until(console, client, key, |console| !console.occupied());
    assert!(matches!(
        console.presentation,
        Presentation::Text(_) | Presentation::Fixed(_)
    ));
    console.presentation = Presentation::Fixed("drop help");
    assert_eq!(
        client.retained_bytes(),
        baseline,
        "help retained old projection or preparation backing"
    );
    install_metrics_terminal(console, key, RAW);
    console.project_metrics(client);
    console.show_error(
        None,
        &error(ErrorKind::Busy, "explicit synchronous refusal"),
    );
    assert_eq!(
        client.retained_bytes(),
        baseline,
        "error retained projection"
    );
    install_metrics_terminal(console, key, RAW);
    console.project_metrics(client);
    let charge = client.retained_bytes();
    // Exactly one arena fits. Replacing its terminal must drop it before
    // admitting the next table, including scratch overlap.
    let need = crate::metrics::scratch_bytes(RAW.len()).unwrap()
        + RAW.len()
        + std::alloc::Layout::array::<crate::metrics::Row>(
            usize::try_from(client.negotiated_limits().unwrap().page_client_request).unwrap(),
        )
        .unwrap()
        .size();
    let available = client.negotiated_limits().unwrap().cache_bytes - baseline;
    let blocker = client
        .reserve_caller_bytes(available - u64::try_from(need).unwrap())
        .unwrap();
    install_metrics_terminal(console, key, RAW);
    console.project_metrics(client);
    assert!(matches!(
        console.presentation,
        Presentation::Terminal {
            metrics: crate::metrics::State::Available(_),
            ..
        }
    ));
    drop(blocker);
    assert_eq!(client.retained_bytes(), charge);
    console.connection_ended();
    assert!(matches!(&console.presentation,Presentation::Terminal{identity,..} if *identity==old));
    assert_eq!(
        client.retained_bytes(),
        charge,
        "retained stale terminal lost its projection"
    );
    // A separately admitted wire error exercises the other incumbent path.
    let limits = Limits::default();
    let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
    decoder
        .expect(
            RequestId(77),
            &Request::RegistryList(RegistryList {
                session: key.session,
                limit: 1,
                cursor: None,
            }),
        )
        .unwrap();
    let error = error(ErrorKind::Unavailable, "test connection ended");
    let payload=serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"77","error":{"code":error.kind.code(),"message":error.message,"data":error}})).unwrap();
    let wire = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 77,
            payload,
        },
        &limits,
    )
    .unwrap();
    let error = decoder.feed(&wire).unwrap().pop().unwrap().1.unwrap_err();
    console.disconnected(error);
    assert!(
        matches!(console.presentation, Presentation::Error(..)),
        "disconnect kept a stale metrics cache"
    );
    assert_eq!(client.retained_bytes(), baseline);
    console.presentation = Presentation::Fixed("session replacement");
    assert_eq!(client.retained_bytes(), baseline);
    eprintln!(
        "metrics owned identity, stale request, preparation, help/error/replacement and retained-disconnect witnesses passed"
    );
}
pub(crate) fn fail_observation(console: &Console) {
    console.mailbox.failed.store(true, Ordering::Release);
}

fn described(
    session: SessionId,
    schema: &serde_json::Value,
) -> ReplyHandle<sc_view::response::RawRegistryDescription> {
    described_as(session, "new.synthetic", schema)
}
fn described_as(
    session: SessionId,
    registry_id: &str,
    schema: &serde_json::Value,
) -> ReplyHandle<sc_view::response::RawRegistryDescription> {
    use sc_view::{
        client::ResponseDecoder,
        frame::{Frame, FrameKind, encode_frame},
        limits::Limits,
    };
    let limits = Limits::default();
    let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
    decoder
        .expect(
            RequestId(2),
            &Request::RegistryDescribe(RegistryDescribe {
                session,
                registry_id: registry_id.into(),
            }),
        )
        .unwrap();
    let result = serde_json::json!({"session":session,"registry_id":registry_id,"metadata":{"summary":"Synthetic fixture","description":"Fixture","inputs":[],"outputs":[]},"params_schema":schema,"output_schema":{}});
    let payload =
        serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":result})).unwrap();
    assert!(payload.len() < usize::try_from(limits.json_bytes).unwrap());
    let wire = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 2,
            payload,
        },
        &limits,
    )
    .unwrap();
    let ViewReply::RegistryDescription(description) =
        decoder.feed(&wire).unwrap().pop().unwrap().1.unwrap()
    else {
        panic!("description")
    };
    description
}
#[allow(
    clippy::disallowed_methods,
    reason = "bounded test wait for actual worker and transport owners"
)]
fn drain_to(client: &mut Client, expected: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        for event in client.poll() {
            if let sc_view::client::ClientEvent::Response { request, .. } = event {
                client.cancel(request);
            }
        }
        if client.retained_bytes() == expected {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "retained {} expected {expected}",
            client.retained_bytes()
        );
        std::thread::yield_now();
    }
}
#[allow(
    clippy::disallowed_methods,
    reason = "bounded test wait for actual parser publication"
)]
fn wait_done(console: &Console) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if matches!(*console.mailbox.stage.lock().unwrap(), Stage::Done(_)) {
            return;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}
#[allow(
    clippy::disallowed_methods,
    reason = "production try_lock polling may defer a transition; bounded private driver preserves that behavior"
)]
fn poll_until(
    console: &mut Console,
    client: &mut Client,
    key: ViewKey,
    ready: impl Fn(&Console) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        console.poll(client, Some(key));
        if ready(console) {
            return;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}
fn install_catalog(
    console: &mut Console,
    client: &Client,
    key: ViewKey,
    pages: Vec<ReplyHandle<RegistryListResponse>>,
) {
    console.catalog = None;
    let mut catalog = Catalog::new();
    for page in pages {
        catalog.append(client, key.session, page).unwrap();
    }
    assert!(catalog.complete);
    catalog.owner_credit = Some(credit_layout(client, arc_layout::<Catalog>().unwrap()).unwrap());
    console.catalog = Some(Arc::new(catalog));
    console.presentation = Presentation::Fixed("fixture ready");
}
#[allow(
    clippy::disallowed_methods,
    reason = "wait for the real descriptor/probe response before evicting its cache owner; no cancel request consumes an ID"
)]
fn finish_request(client: &mut Client, target: RequestId) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let mut found = false;
        for event in client.poll() {
            if let sc_view::client::ClientEvent::Response { request, .. } = event {
                found |= request == target;
                client.cancel(request);
            }
        }
        if found {
            return;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}
fn probe(client: &mut Client, key: ViewKey) -> RequestId {
    let request = client
        .submit(&Request::RegistryList(RegistryList {
            session: key.session,
            limit: 1,
            cursor: None,
        }))
        .unwrap();
    finish_request(client, request);
    request
}

#[allow(
    clippy::disallowed_methods,
    reason = "bounded wait retains the actual charged descriptor response across operations"
)]
fn take_description(
    client: &mut Client,
    target: RequestId,
) -> ReplyHandle<sc_view::response::RawRegistryDescription> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        for event in client.poll() {
            if let sc_view::client::ClientEvent::Response { request, reply } = event {
                client.cancel(request);
                if request == target {
                    let ViewReply::RegistryDescription(description) = reply.unwrap() else {
                        panic!("expected actual selected description")
                    };
                    return description;
                }
            }
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}

pub(crate) fn old_description_after_new_operation(
    console: &mut Console,
    client: &mut Client,
    key: ViewKey,
) {
    console.presentation = Presentation::Fixed("ready");
    let baseline = client.retained_bytes();
    assert!(console.editor.set("db.stats"));
    console.submit_line(client, key).unwrap();
    wait_selected(console);
    poll_until(console, client, key, |console| {
        console.description.is_some()
    });
    let (old_request, old_identity, ..) = console.description.unwrap();
    let old = take_description(client, old_request);
    console.invalidate();
    poll_until(console, client, key, |console| !console.occupied());
    assert!(console.editor.set("help db.stats"));
    console.submit_line(client, key).unwrap();
    wait_selected(console);
    poll_until(console, client, key, |console| {
        console.description.is_some()
    });
    let selected = console.description.unwrap();
    let (request, identity, ..) = selected;
    assert_eq!(identity.operation, old_identity.operation + 1);
    assert_eq!(identity.incarnation, old_identity.incarnation);
    assert_eq!(request.0, old_request.0 + 1);
    let current = take_description(client, request);
    console.presentation = Presentation::Fixed("awaiting current selected description");
    console.response(old_request, Ok(ViewReply::RegistryDescription(old)));
    assert!(console.description == Some(selected));
    assert!(console.description_reply.is_none());
    assert!(console.terminal.is_none());
    console.poll(client, Some(key));
    console.poll(client, Some(key));
    assert!(
        console.description == Some(selected),
        "more than one selected request"
    );
    assert_eq!(console.active, Some(identity));
    assert!(matches!(
        console.presentation,
        Presentation::Fixed("awaiting current selected description")
    ));
    console.response(request, Ok(ViewReply::RegistryDescription(current)));
    poll_until(console, client, key, |console| {
        console.description_reply.is_none()
    });
    wait_done(console);
    poll_until(console, client, key, |console| !console.occupied());
    assert_eq!(console.last_identity, Some(identity));
    let Presentation::Text(text) = &console.presentation else {
        panic!("current selected description did not publish help")
    };
    assert!(text.as_str().starts_with(HELP_NOTE), "{}", text.as_str());
    assert!(
        text.as_str().contains("Usage: sc db stats [OPTIONS]"),
        "{}",
        text.as_str()
    );
    assert!(console.terminal.is_none());
    console.presentation = Presentation::Fixed("ready");
    drain_to(client, baseline);
    assert_eq!(
        probe(client, key).0,
        request.0 + 1,
        "old description enqueued a command"
    );
    drain_to(client, baseline);
}

pub(crate) fn selected_description_mismatches(
    console: &mut Console,
    client: &mut Client,
    key: ViewKey,
) {
    for (session, registry_id) in [
        (key.session, "other.synthetic"),
        (SessionId([255; 16]), "db.stats"),
    ] {
        assert_ne!((session, registry_id), (key.session, "db.stats"));
        console.presentation = Presentation::Fixed("ready");
        let baseline = client.retained_bytes();
        assert!(console.editor.set("db.stats"));
        console.submit_line(client, key).unwrap();
        wait_selected(console);
        poll_until(console, client, key, |console| {
            console.description.is_some()
        });
        let (request, identity, ..) = console.description.unwrap();
        finish_request(client, request);
        let selected = console.description;
        console.poll(client, Some(key));
        assert!(
            console.description == selected,
            "duplicate selected descriptor request"
        );
        console.response(
            request,
            Ok(ViewReply::RegistryDescription(described_as(
                session,
                registry_id,
                &serde_json::json!({"type":"object","properties":{}}),
            ))),
        );
        poll_until(console, client, key, |console| {
            console.description_reply.is_none()
        });
        wait_done(console);
        poll_until(console, client, key, |console| !console.occupied());
        assert!(
            matches!(&console.presentation, Presentation::Text(text) if text.as_str()=="registry description does not match the selected operation")
        );
        assert_eq!(console.last_identity, Some(identity));
        assert!(console.description.is_none());
        assert!(console.terminal.is_none());
        console.presentation = Presentation::Fixed("ready");
        drain_to(client, baseline);
        assert_eq!(
            probe(client, key).0,
            request.0 + 1,
            "mismatched description enqueued a command"
        );
        drain_to(client, baseline);
    }
}

// Fixtures enter through the decoded page/description owners and the production
// mailbox, parser, sealing, and consumer. Only the external registry server is substituted.
fn resolved_fixture(
    console: &mut Console,
    client: &mut Client,
    key: ViewKey,
    line: &str,
    schema: &serde_json::Value,
    expected: Result<&serde_json::Value, &str>,
) {
    console.presentation = Presentation::Fixed("fixture ready");
    assert!(console.editor.set(""));
    let baseline = client.retained_bytes();
    assert!(console.editor.set(line));
    let pointer = console.editor.buffer.as_slice().as_ptr();
    console.submit_line(client, key).unwrap();
    wait_selected(console);
    poll_until(console, client, key, |console| {
        console.description.is_some() || console.active.is_none()
    });
    let (request, identity, index, intent) = console.description.unwrap();
    finish_request(client, request);
    let description = described(key.session, schema);
    let parsed = worker::parse_description(
        || true,
        worker::ParseInput {
            raw: description.raw(),
            identity,
            catalog: console.catalog.as_ref().unwrap(),
            index,
            intent,
            input: line,
        },
    );
    match &expected {
        Ok(params) => assert!(
            matches!(parsed,Ok(sc_api::command_line::Line::Run{params:ref actual,..}) if actual==*params)
        ),
        Err(kind) => match *kind {
            "encode" => {
                let Ok(sc_api::command_line::Line::Run { id, params }) = parsed else {
                    panic!("encode input did not parse")
                };
                let encoded = serde_json::to_vec(&sc_view::request::CommandRequest {
                    registry_id: id,
                    params,
                    knob_overrides: std::collections::BTreeMap::new(),
                    expected: key,
                })
                .unwrap();
                assert!(encoded.len() > console.capacity);
            }
            "help" => assert!(
                matches!(parsed,Ok(sc_api::command_line::Line::Text(ref text)) if text.len()+HELP_NOTE.len()+1>console.capacity)
            ),
            "error" => assert!(parsed.unwrap_err().len() > console.capacity),
            _ => panic!("fixture kind"),
        },
    }
    console.response(request, Ok(ViewReply::RegistryDescription(description)));
    poll_until(console, client, key, |console| {
        console.description_reply.is_none()
    });
    wait_done(console);
    {
        let slot = console.mailbox.stage.lock().unwrap();
        let Stage::Done(completion) = &*slot else {
            unreachable!()
        };
        assert_eq!(completion.identity, identity);
        match &expected {
            Ok(_) => assert!(matches!(completion.output, Output::Prepared(_))),
            Err(kind) => assert!(
                matches!(completion.output,Output::Fixed(message) if message==if *kind=="encode"{"Command encoding refused; complete local details unavailable. No command was submitted."}else{DETAILS_UNAVAILABLE}),
                "overflow published partial text or prepared fields"
            ),
        }
    }
    if expected.is_ok() {
        console.invalidate();
    }
    poll_until(console, client, key, |console| {
        console.active.is_none() || console.terminal.is_some()
    });
    assert!(!console.occupied());
    assert!(console.terminal.is_none());
    assert_eq!(console.operation_request, Some(request));
    assert_ne!(console.editor.buffer.as_slice().as_ptr(), pointer);
    assert_eq!(console.editor.as_str(), "");
    drain_to(client, baseline);
    let next = probe(client, key);
    assert_eq!(next.0, request.0 + 1, "fixture enqueued an Engine command");
    drain_to(client, baseline);
}
#[allow(
    clippy::too_many_lines,
    reason = "one actual consumer path witness covers descriptor reuse and both consuming API failures"
)]
pub(crate) fn synchronous_paths(console: &mut Console, client: &mut Client, key: ViewKey) {
    console.presentation = Presentation::Fixed("ready");
    assert!(console.editor.set(""));
    let baseline = client.retained_bytes();
    assert!(console.editor.set("db.stats"));
    console.submit_line(client, key).unwrap();
    wait_selected(console);
    let completion_pointer = {
        let slot = console.mailbox.stage.lock().unwrap();
        let Stage::Selected(job, ..) = &*slot else {
            panic!("selected")
        };
        job.completion.as_slice().as_ptr()
    };
    let mut last = None;
    loop {
        match client.submit(&Request::RegistryList(RegistryList {
            session: key.session,
            limit: 1,
            cursor: None,
        })) {
            Ok(request) => last = Some(request),
            Err(error) => {
                assert!(matches!(
                    error.kind,
                    ErrorKind::ResourceExhausted | ErrorKind::Busy
                ));
                break;
            }
        }
    }
    assert!(last.is_some());
    poll_until(console, client, key, |console| console.active.is_none());
    assert!(console.active.is_none());
    assert!(console.description.is_none());
    let Presentation::Text(text) = &console.presentation else {
        panic!("descriptor failure did not reuse its completion")
    };
    assert_eq!(text.buffer.as_slice().as_ptr(), completion_pointer);
    assert!(text.as_str().contains(
        "Console local ResourceExhausted (-32004)\nclient in-flight request limit reached"
    ));
    drain_to(client, baseline + console.capacity as u64);
    console.presentation = Presentation::Fixed("ready");
    assert_eq!(client.retained_bytes(), baseline);
    let next = probe(client, key);
    assert_eq!(next.0, last.unwrap().0 + 1);
    drain_to(client, baseline);
    let stale = ViewKey {
        epoch: key.epoch + 1,
        ..key
    };
    assert!(console.editor.set("db.stats"));
    console.submit_line(client, stale).unwrap();
    wait_selected(console);
    poll_until(console, client, stale, |console| {
        console.description.is_some() || console.active.is_none()
    });
    let (request, identity, index, intent) = console.description.unwrap();
    finish_request(client, request);
    console.response(
        request,
        Ok(ViewReply::RegistryDescription(described(
            key.session,
            &serde_json::json!({"type":"object","properties":{}}),
        ))),
    );
    poll_until(console, client, stale, |console| console.active.is_none());
    assert!(
        matches!(console.presentation,Presentation::LocalError{kind:ErrorKind::StaleView,key:Some(actual),identity:Some(actual_id),request:Some(actual_request),..} if actual==stale&&actual_id==identity&&actual_request==request)
    );
    assert!(!console.occupied());
    assert!(console.terminal.is_none());
    assert_eq!(
        index,
        console
            .catalog
            .as_ref()
            .unwrap()
            .ids()
            .position(|id| id == "db.stats")
            .unwrap()
    );
    assert!(intent == Intent::Run);
    drain_to(client, baseline);
    let next = probe(client, key);
    assert_eq!(next.0, request.0 + 1);
    drain_to(client, baseline);
    install_catalog(
        console,
        client,
        key,
        vec![decoded_page(key.session, &["new.synthetic"], None)],
    );
    assert!(console.editor.set(""));
    let baseline = client.retained_bytes();
    assert!(console.editor.set("new.synthetic"));
    console.submit_line(client, key).unwrap();
    wait_selected(console);
    poll_until(console, client, key, |console| {
        console.description.is_some() || console.active.is_none()
    });
    let (request, identity, ..) = console.description.unwrap();
    finish_request(client, request);
    console.response(
        request,
        Ok(ViewReply::RegistryDescription(described(
            key.session,
            &serde_json::json!({"type":"object","properties":{}}),
        ))),
    );
    poll_until(console, client, key, |console| {
        console.description_reply.is_none()
    });
    wait_done(console);
    assert!(prepared(console));
    let limit = client.negotiated_limits().unwrap().cache_bytes;
    let blocker = client
        .reserve_caller_bytes(limit - client.retained_bytes())
        .unwrap();
    poll_until(console, client, key, |console| {
        console.active.is_none() || console.terminal.is_some()
    });
    assert!(
        matches!(console.presentation,Presentation::LocalError{kind:ErrorKind::ResourceExhausted,identity:Some(actual),request:Some(actual_request),..} if actual==identity&&actual_request==request)
    );
    assert_eq!(
        client.retained_bytes(),
        limit - console.capacity as u64,
        "consuming enqueue failure reacquired its released completion"
    );
    assert!(!console.occupied());
    assert!(console.terminal.is_none());
    drop(blocker);
    drain_to(client, baseline);
    let next = probe(client, key);
    assert_eq!(next.0, request.0 + 1);
    drain_to(client, baseline);
    println!(
        "Actual descriptor failure reused original completion pointer; stale preparation and exhausted enqueue retained exact fixed kind/code/identity/request with no new J, no Engine enqueue and exact owner baselines"
    );
}
#[allow(
    clippy::too_many_lines,
    reason = "one consumer boundary matrix checks exact owners, atomic outputs and no enqueue"
)]
pub(crate) fn consumer_boundaries(console: &mut Console, client: &mut Client, key: ViewKey) {
    let j = console.capacity;
    let backing = (console.editor.buffer.as_slice().as_ptr(), j);
    let used = client.retained_bytes();
    assert!(console.editor.set(&"α".repeat(j / 2)));
    assert_eq!(console.editor.len, j);
    assert_eq!(
        egui::TextBuffer::insert_text(&mut console.editor, "x", egui::text::CharIndex(1)),
        0
    );
    assert!(console.editor.refused);
    assert_eq!(console.editor.as_str(), "α".repeat(j / 2));
    assert_eq!(
        (
            console.editor.buffer.as_slice().as_ptr(),
            console.editor.buffer.capacity()
        ),
        backing
    );
    assert_eq!(client.retained_bytes(), used);
    assert!(!console.occupied());
    assert!(console.editor.set(""));
    install_catalog(
        console,
        client,
        key,
        vec![decoded_page(key.session, &["new.synthetic"], None)],
    );
    let schema = serde_json::json!({"type":"object","properties":{"values":{"type":"array","items":{"type":"string"}}},"required":["values"]});
    let line = format!(
        "new.synthetic --values {}",
        vec![format!("'{}'", "\\".repeat(4090)); 140].join(" ")
    );
    assert!(line.len() < j);
    resolved_fixture(console, client, key, &line, &schema, Err("encode"));
    let choice = "e".repeat(3000);
    let props = (0..384)
        .map(|i| {
            (
                format!("p{i:03}"),
                serde_json::json!({"$ref":"#/$defs/Choice"}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let schema = serde_json::json!({"type":"object","properties":props,"$defs":{"Choice":{"type":"string","enum":[choice]}}});
    resolved_fixture(
        console,
        client,
        key,
        "help new.synthetic",
        &schema,
        Err("help"),
    );
    let schema = serde_json::json!({"type":"object","properties":{"choice":{"type":"string","enum":["a","b"]}}});
    let prefix = "new.synthetic --choice ";
    let line = format!("{prefix}{}", "x".repeat(j - prefix.len()));
    assert_eq!(line.len(), j);
    resolved_fixture(console, client, key, &line, &schema, Err("error"));
    let props = (0..128)
        .map(|i| (format!("p{i:03}"), serde_json::json!({"type":"integer"})))
        .collect::<serde_json::Map<_, _>>();
    let params = (0..128)
        .map(|i| (format!("p{i:03}"), serde_json::json!(i)))
        .collect::<serde_json::Map<_, _>>();
    let line = format!(
        "new.synthetic {}",
        (0..128)
            .map(|i| format!("--p{i:03} {i}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    resolved_fixture(
        console,
        client,
        key,
        &line,
        &serde_json::json!({"type":"object","properties":props}),
        Ok(&serde_json::Value::Object(params)),
    );
    let props = (0..32)
        .map(|i| {
            (
                format!("p{i:03}"),
                serde_json::json!({"$ref":"#/$defs/Shared"}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let params = (0..32)
        .map(|i| {
            (
                format!("p{i:03}"),
                serde_json::json!({"n":i,"blob":"a".repeat(512)}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let line = format!(
        "new.synthetic {}",
        params
            .iter()
            .map(|(name, value)| format!("--{name} '{value}'"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let schema = serde_json::json!({"type":"object","properties":props,"$defs":{"Shared":{"type":"object","properties":{"n":{"type":"integer"},"blob":{"type":"string"}},"required":["n","blob"]}}});
    resolved_fixture(
        console,
        client,
        key,
        &line,
        &schema,
        Ok(&serde_json::Value::Object(params)),
    );
    let ids = (0..512)
        .map(|i| format!("c{i:03}.query"))
        .collect::<Vec<_>>();
    let refs = ids.iter().map(String::as_str).collect::<Vec<_>>();
    install_catalog(
        console,
        client,
        key,
        vec![
            decoded_page_summary(key.session, &refs[..256], Some("next"), 3000),
            decoded_page_summary(key.session, &refs[256..], None, 3000),
        ],
    );
    let baseline = client.retained_bytes();
    let previous = probe(client, key);
    drain_to(client, baseline);
    assert!(console.editor.set("commands"));
    console.submit_line(client, key).unwrap();
    wait_done(console);
    poll_until(console, client, key, |console| {
        console.active.is_none() || console.terminal.is_some()
    });
    assert!(matches!(
        console.presentation,
        Presentation::Fixed(
            "Command directory exceeds completion capacity (-32004); no partial list is shown."
        )
    ));
    assert!(!console.occupied());
    assert!(console.terminal.is_none());
    drain_to(client, baseline);
    let next = probe(client, key);
    assert_eq!(next.0, previous.0 + 1);
    drain_to(client, baseline);
    assert!(console.editor.set("help"));
    console.submit_line(client, key).unwrap();
    let identity = console.active.unwrap();
    wait_done(console);
    poll_until(console, client, key, |console| !console.occupied());
    assert!(
        matches!(&console.presentation, Presentation::Text(text) if text.as_str()=="Run a discovered registry command by dotted or space-separated name.\nhelp [COMMAND]  Show schema-backed registry command help.\ncommands [PREFIX]  List discovered registry IDs and summaries.")
    );
    assert_eq!(console.last_identity, Some(identity));
    assert!(console.description.is_none());
    assert!(console.terminal.is_none());
    console.presentation = Presentation::Fixed("ready");
    drain_to(client, baseline);
    assert_eq!(
        probe(client, key).0,
        next.0 + 1,
        "follow-up help enqueued a command"
    );
    drain_to(client, baseline);
    println!(
        "Production consumer boundaries: exact J={j} UTF-8 + one-byte refusal; escaped encoding, help/error/directory overflow; 128 tiny properties; 32 repeated refs; no partial outputs, no Engine enqueue, exact owner baselines"
    );
}
pub(crate) fn resolving(console: &Console) -> bool {
    console.description.is_none()
        && console.operation_request.is_some()
        && matches!(
            *console.mailbox.stage.lock().unwrap(),
            Stage::Resolve(_) | Stage::Working | Stage::Done(_)
        )
}
pub(crate) fn prepared(console: &Console) -> bool {
    matches!(
        *console.mailbox.stage.lock().unwrap(),
        Stage::Done(Completion {
            output: Output::Prepared(_),
            ..
        })
    )
}

#[test]
fn console_editor_and_completion_admit_before_growth() {
    let mut bytes = [0; 8];
    let mut len = 0;
    assert_eq!(insert(&mut bytes, &mut len, "αβ", 0), 2);
    assert_eq!(insert(&mut bytes, &mut len, "🙂", 1), 1);
    assert_eq!(std::str::from_utf8(&bytes[..len]).unwrap(), "α🙂β");
    assert_eq!(insert(&mut bytes, &mut len, "x", 0), 0);
    assert_eq!(std::str::from_utf8(&bytes[..len]).unwrap(), "α🙂β");
    delete(&mut bytes, &mut len, 1..2);
    assert_eq!(std::str::from_utf8(&bytes[..len]).unwrap(), "αβ");
    assert_eq!(insert(&mut bytes, &mut len, "xy", 1), 2);
    assert_eq!(std::str::from_utf8(&bytes[..len]).unwrap(), "αxyβ");
}

#[test]
fn console_requires_complete_charged_catalog() {
    assert!(
        validate_page(
            sc_view::SessionId([1; 16]),
            sc_view::SessionId([2; 16]),
            None,
            ["db.stats"].into_iter()
        )
        .is_err()
    );
    assert!(
        validate_page(
            sc_view::SessionId([1; 16]),
            sc_view::SessionId([1; 16]),
            None,
            ["db.stats", "db.stats"].into_iter()
        )
        .is_err()
    );
    assert!(
        validate_page(
            sc_view::SessionId([1; 16]),
            sc_view::SessionId([1; 16]),
            Some("z.last"),
            ["a.first"].into_iter()
        )
        .is_err()
    );
    assert!(
        validate_page(
            sc_view::SessionId([1; 16]),
            sc_view::SessionId([1; 16]),
            Some("a.first"),
            ["new.synthetic", "z.last"].into_iter()
        )
        .is_ok()
    );
}

fn fixture() -> Catalog {
    use sc_view::{
        client::ResponseDecoder,
        frame::{Frame, FrameKind, encode_frame},
        limits::Limits,
        response::RegistryListResponse,
    };
    let session = SessionId([1; 16]);
    let limits = Limits::default();
    let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
    decoder
        .expect(
            RequestId(7),
            &Request::RegistryList(RegistryList {
                session,
                limit: 16,
                cursor: None,
            }),
        )
        .unwrap();
    let payload = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"7","result": RegistryListResponse { session, commands: ["a.first", "new.synthetic", "z.last"].into_iter().map(|id| sc_view::response::RegistryCommand { registry_id:id.into(), summary:format!("summary {id}"), kind:sc_view::response::RegistryCommandKind::Query, undoable:false,cancellable:false }).collect(), next:None }})).unwrap();
    let frame = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 7,
            payload,
        },
        &limits,
    )
    .unwrap();
    let ViewReply::RegistryList(page) = decoder.feed(&frame).unwrap().pop().unwrap().1.unwrap()
    else {
        panic!("fixture list")
    };
    Catalog {
        pages: vec![page],
        rows: (0..3).map(|row| Row { page: 0, row }).collect(),
        complete: true,
        ..Catalog::new()
    }
}
#[test]
fn console_selected_description_rejects_wrong_envelope() {
    let catalog = fixture();
    let expected = ViewKey {
        session: SessionId([1; 16]),
        design: 1,
        generation: 0,
        epoch: 0,
        revision: 0,
    };
    for (session, id) in [
        (expected.session, "other.synthetic"),
        (SessionId([2; 16]), "new.synthetic"),
    ] {
        let description = described_as(
            session,
            id,
            &serde_json::json!({"type":"object","properties":{}}),
        );
        let result = worker::parse_description(
            || true,
            worker::ParseInput {
                raw: description.raw(),
                identity: Identity {
                    incarnation: 1,
                    operation: 1,
                    expected,
                },
                catalog: &catalog,
                index: 1,
                intent: Intent::Run,
                input: "new.synthetic",
            },
        );
        assert_eq!(
            result.unwrap_err(),
            "registry description does not match the selected operation"
        );
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one decoded registry fixture proves shared classification and described parsing together"
)]
fn console_shared_actions_and_help() {
    use sc_api::command_line::Line;
    let catalog = fixture();
    for input in ["new.synthetic --n 7", "new synthetic --n 7"] {
        assert!(matches!(
            worker::selected(&catalog, input).unwrap(),
            worker::Selection::Command(1, Intent::Run)
        ));
    }
    assert!(matches!(
        worker::selected(&catalog, "help new synthetic").unwrap(),
        worker::Selection::Command(1, Intent::Help)
    ));
    for input in [
        "knobs",
        "set a=1",
        "unset a",
        "log",
        "undo",
        "redo",
        "save a",
        "explain API0001",
        "quit",
        "exit",
    ] {
        assert!(matches!(
            worker::selected(&catalog, input).unwrap(),
            worker::Selection::Action(_)
        ));
    }
    let expected = ViewKey {
        session: SessionId([1; 16]),
        design: 1,
        generation: 0,
        epoch: 0,
        revision: 0,
    };
    let raw = serde_json::json!({"session":expected.session,"registry_id":"new.synthetic","metadata":{"summary":"A new command","description":"First line.\nSecond line.","inputs":[],"outputs":[]},"params_schema":{"type":"object","properties":{"n":{"type":"integer"},"names":{"type":"array","items":{"type":"string"}},"data":{"type":"object"},"omitted":{"type":"integer","default":9}},"required":["n"]},"output_schema":{"unused":[1,2,3]}}).to_string();
    let parse = |input, intent| {
        worker::parse_description(
            || true,
            worker::ParseInput {
                raw: &raw,
                identity: Identity {
                    incarnation: 1,
                    operation: 1,
                    expected,
                },
                catalog: &catalog,
                index: 1,
                intent,
                input,
            },
        )
    };
    assert_eq!(
        parse(
            "new synthetic --n 7 --names a b --data '{\"x\":true}'",
            Intent::Run
        )
        .unwrap(),
        Line::Run {
            id: "new.synthetic".into(),
            params: serde_json::json!({"n":7,"names":["a","b"],"data":{"x":true}})
        }
    );
    assert_eq!(
        parse("new.synthetic --n 7 --hermetic", Intent::Run).unwrap_err(),
        "`--hermetic` does not apply in the shell"
    );
    for (line, flag) in [
        ("new.synthetic --n 7 --run-dir a", "run-dir"),
        ("new.synthetic --n 7 --sarif a", "sarif"),
        ("new.synthetic --n 7 --set a=1", "set"),
    ] {
        assert_eq!(
            parse(line, Intent::Run).unwrap_err(),
            format!("`--{flag}` does not apply in the shell")
        );
    }
    assert_eq!(
        parse("help new.synthetic", Intent::Help).unwrap(),
        parse("new.synthetic --help", Intent::Run).unwrap()
    );
    let Line::Text(help) = parse("help new.synthetic", Intent::Help).unwrap() else {
        panic!("missing schema help")
    };
    assert!(help.contains("--n"));
    assert!(help.contains("First line."));
    let cancelled = worker::parse_description(
        || false,
        worker::ParseInput {
            raw: &raw,
            identity: Identity {
                incarnation: 1,
                operation: 1,
                expected,
            },
            catalog: &catalog,
            index: 1,
            intent: Intent::Run,
            input: "new.synthetic --n 7",
        },
    )
    .unwrap_err();
    assert_eq!(cancelled, "Console operation cancelled.");
    let mut incomplete = fixture();
    incomplete.complete = false;
    assert_eq!(
        worker::selected(&incomplete, "new.synthetic")
            .err()
            .unwrap()
            .0,
        "console catalog is incomplete"
    );
}

#[test]
fn console_pinned_allocation_layouts_cover_concrete_owners() {
    #[repr(C, align(2))]
    struct ArcInner<T> {
        strong: std::sync::atomic::AtomicUsize,
        weak: std::sync::atomic::AtomicUsize,
        data: T,
    }
    for (name, actual, mirror) in [
        (
            "Mailbox",
            arc_layout::<Mailbox>().unwrap(),
            Layout::new::<ArcInner<Mailbox>>(),
        ),
        (
            "Catalog",
            arc_layout::<Catalog>().unwrap(),
            Layout::new::<ArcInner<Catalog>>(),
        ),
        (
            "Stop",
            arc_layout::<std::sync::atomic::AtomicBool>().unwrap(),
            Layout::new::<ArcInner<std::sync::atomic::AtomicBool>>(),
        ),
        (
            "CallerCredit",
            arc_layout::<CallerCredit>().unwrap(),
            Layout::new::<ArcInner<CallerCredit>>(),
        ),
    ] {
        assert_eq!(actual, mirror, "{name}");
        println!("{name}: size={} align={}", mirror.size(), mirror.align());
    }
    assert_eq!(std::mem::offset_of!(ArcInner<Mailbox>, data), 16);
    assert_eq!(std::mem::offset_of!(ArcInner<Catalog>, data), 16);
    let surrounding =
        egui::output::IMESurroundingText::from_text(&"α".repeat(4000), 4000, 4000, None);
    let payload = surrounding.available().unwrap();
    assert_eq!(payload.text.capacity(), 4000);
    assert_eq!(payload.text.len(), 4000);
    assert_eq!(payload.text.clone().capacity(), 4000);
    let preedit = "🙂".repeat(262_144);
    assert_eq!(preedit.as_str().to_owned().capacity(), 1_048_576);
    println!(
        "Toolkit retained reservation J=1048576: {}",
        EditorRetention::bytes(1_048_576).unwrap()
    );
}

#[test]
fn console_error_owners_preserve_complete_fields() {
    use sc_view::{
        client::ResponseDecoder,
        error::Retry,
        frame::{Frame, FrameKind, encode_frame},
        limits::Limits,
    };
    let key = ViewKey {
        session: SessionId([9; 16]),
        design: 7,
        generation: 5,
        epoch: 11,
        revision: 0,
    };
    let expected = ViewError {
        kind: ErrorKind::StaleView,
        message: "exact multibyte α detail\nsecond line".into(),
        session: Some(key.session),
        key: Some(key),
        retry: Some(Retry {
            retryable: false,
            after_ms: Some(37),
        }),
    };
    let limits = Limits::default();
    let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
    decoder
        .expect(
            RequestId(2),
            &Request::RegistryDescribe(RegistryDescribe {
                session: key.session,
                registry_id: "db.stats".into(),
            }),
        )
        .unwrap();
    let payload=serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","error":{"code":-32002,"message":expected.message,"data":expected}})).unwrap();
    let wire = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 2,
            payload,
        },
        &limits,
    )
    .unwrap();
    let error = decoder.feed(&wire).unwrap().pop().unwrap().1.unwrap_err();
    let retained = error.clone();
    drop(error);
    drop(decoder);
    let Presentation::Error(error, None) = Presentation::Error(retained, None) else {
        unreachable!()
    };
    assert_eq!(*error, expected);
    assert_eq!(error.kind.code(), -32002);
    assert_eq!(error.message, "exact multibyte α detail\nsecond line");
    assert_eq!(error.session, Some(key.session));
    assert_eq!(error.key, Some(key));
    assert_eq!(error.retry.as_ref().unwrap().after_ms, Some(37));
}
