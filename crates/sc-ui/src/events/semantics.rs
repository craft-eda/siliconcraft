use super::tests::*;
use super::*;
use sc_api::{diag::Severity, event::TaskKey};
use sc_view::{
    client::Client,
    observation::{
        DiagnosticDisposition, DiagnosticId, DiagnosticOrigin, ObservedStepState, StreamState,
    },
    response::{PublicationStatus, Readiness},
};
use sc_view::{limits::Limits, observation::ObservationsQuery};
use serde_json::{Value, json};
use std::time::Instant;

fn apply(events: &mut Events, client: &Client, page: Value, limit: u32) {
    let query = ObservationsQuery {
        session: key().session,
        after: page["after"].as_u64().unwrap(),
        limit,
    };
    let raw = raw(page, limit, &Limits::default());
    assert!(events.consume(client, &raw, query), "projection refused");
}
fn assert_current(events: &Events, attempt: u64, done: u64, total: u64, state: ObservedStepState) {
    let bank = events.bank();
    let current = bank.current.as_ref().unwrap();
    assert_eq!(current.attempt, Some(attempt));
    assert_eq!(bank.current_step(), Some("db.stats.s1"));
    assert!(!current.step_truncated);
    assert_eq!(current.state, state);
    assert_eq!(
        (current.progress.done, current.progress.total),
        (done, total)
    );
    assert_eq!(current.key, Some(key()));
    assert_eq!(current.readiness, Readiness::Ready);
    assert_eq!(current.publication, PublicationStatus::Queued);
}
pub(crate) fn current_summary(client: &Client) {
    let mut events = Events::new(client, key().session, Instant::now()).unwrap();
    apply(
        &mut events,
        client,
        page(
            vec![record(
                1,
                json!({"kind":"step_state","state":"running","readiness":"unavailable","publication":"detached"}),
            )],
            0,
            100,
        ),
        1,
    );
    assert_current(&events, 1, 10, 10, ObservedStepState::Ok);
    assert_eq!(events.after, 1);
    let mut next = page(
        vec![record(2, json!({"kind":"progress","done":3,"total":1000}))],
        1,
        100,
    );
    next["current"] = current(2, 6, 0);
    apply(&mut events, client, next, 1);
    assert_current(&events, 2, 6, 0, ObservedStepState::Ok);
    assert_eq!(events.after, 2);
    let mut empty = page(vec![], 2, 2);
    empty["current"] = current(2, 9, 4);
    apply(&mut events, client, empty, 1);
    assert_current(&events, 2, 9, 4, ObservedStepState::Ok);
    assert_eq!(events.after, 2);
    assert!(events.bank().rows.is_empty());
}
#[allow(
    clippy::too_many_lines,
    reason = "one retained preview follows every actual finality boundary and complete diagnostic identity"
)]
pub(crate) fn finality_and_identity(client: &Client) {
    let mut events = Events::new(client, key().session, Instant::now()).unwrap();
    apply(
        &mut events,
        client,
        page(
            vec![record(
                1,
                json!({"kind":"diagnostic_preview","diagnostic":diagnostic(0)}),
            )],
            0,
            1,
        ),
        1,
    );
    assert_eq!(events.bank().rows[0].receipt(), Some(Receipt::Pending));
    let completed = page(vec![], 1, 1);
    apply(&mut events, client, completed, 1);
    assert_eq!(
        events.bank().rows[0].receipt(),
        Some(Receipt::Pending),
        "current completion is not a final receipt"
    );
    let mut sealed = page(vec![], 1, 1);
    sealed["stream_state"] = json!("exhausted");
    apply(&mut events, client, sealed, 1);
    assert_eq!(events.bank().rows[0].receipt(), Some(Receipt::Ended));
    assert_eq!(
        events.bank().rows[0].finality_text(),
        "Policy finality unavailable: observation delivery ended"
    );
    assert_eq!(events.bank().rows.len(), 1, "sealing must not invent a gap");
    let final_body = json!({"kind":"accepted_diagnostic","diagnostic":diagnostic(0),"disposition":"reported","final_severity":"warning"});
    let mut later = page(vec![record(2, final_body)], 1, 2);
    later["stream_state"] = json!("exhausted");
    apply(&mut events, client, later, 1);
    assert_eq!(events.bank().rows.len(), 1);
    assert_eq!(
        events.bank().rows[0].final_disposition(),
        Some((DiagnosticDisposition::Reported, Some(Severity::Warning)))
    );
    let mut draining = Events::new(client, key().session, Instant::now()).unwrap();
    let mut first = page(
        vec![record(
            1,
            json!({"kind":"diagnostic_preview","diagnostic":diagnostic(0)}),
        )],
        0,
        2,
    );
    first["stream_state"] = json!("exhausted");
    apply(&mut draining, client, first, 1);
    assert_eq!(draining.bank().rows[0].receipt(), Some(Receipt::Awaiting));
    let mut last = page(
        vec![record(
            2,
            json!({"kind":"accepted_diagnostic","diagnostic":diagnostic(0),"disposition":"suppressed","final_severity":null}),
        )],
        1,
        2,
    );
    last["stream_state"] = json!("exhausted");
    apply(&mut draining, client, last, 1);
    assert_eq!(
        draining.bank().rows[0].final_disposition(),
        Some((DiagnosticDisposition::Suppressed, None))
    );
    assert_eq!(draining.bank().rows.len(), 1);
    assert_eq!(events.bank().rows[0].last_receipt, 2);
    for (sequence, origin, task) in [(3, "boundary", None), (4, "env", Some(7))] {
        let mut diagnostic = diagnostic(0);
        diagnostic["id"]["origin"] = json!(origin);
        diagnostic["id"]["task"] = json!(task);
        apply(
            &mut events,
            client,
            page(
                vec![record(
                    sequence,
                    json!({"kind":"accepted_diagnostic","diagnostic":diagnostic,"disposition":"reported","final_severity":"note"}),
                )],
                sequence - 1,
                sequence,
            ),
            1,
        );
    }
    let bank = events.bank();
    assert_eq!(
        bank.rows[0].diagnostic_id(),
        Some((
            key().session,
            DiagnosticId {
                attempt: 1,
                origin: DiagnosticOrigin::Env,
                task: None,
                seq: 0
            }
        ))
    );
    assert_eq!(
        bank.rows[1].diagnostic_id(),
        Some((
            key().session,
            DiagnosticId {
                attempt: 1,
                origin: DiagnosticOrigin::Boundary,
                task: None,
                seq: 0
            }
        ))
    );
    assert_eq!(
        bank.rows[2].diagnostic_id(),
        Some((
            key().session,
            DiagnosticId {
                attempt: 1,
                origin: DiagnosticOrigin::Env,
                task: Some(TaskKey(7)),
                seq: 0
            }
        ))
    );
    assert_eq!(bank.summary(2), Some("safe summary"));
    assert_eq!(bank.step(2), "db.stats.s1");
    assert_eq!(bank.stream, StreamState::Live);
    apply(
        &mut events,
        client,
        page(
            vec![record(
                5,
                json!({"kind":"diagnostic_preview","diagnostic":diagnostic(1)}),
            )],
            4,
            5,
        ),
        1,
    );
    events.disconnected();
    assert_eq!(events.bank().rows[3].receipt(), Some(Receipt::Disconnected));
    assert_eq!(
        events.bank().rows[3].finality_text(),
        "Policy finality unavailable: disconnected"
    );
    assert_eq!(
        events.bank().rows[0].final_disposition(),
        Some((DiagnosticDisposition::Reported, Some(Severity::Warning)))
    );
}

fn server_error(query: ObservationsQuery, code: i32, message: &str) -> ClientError {
    use sc_view::{
        RequestId,
        client::ResponseDecoder,
        frame::{Frame, FrameKind, encode_frame},
        request::Request,
    };
    let limits = Limits::default();
    let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
    decoder
        .expect(RequestId(8), &Request::ObservationsQuery(query))
        .unwrap();
    let kind = match code {
        -32007 => ErrorKind::Busy,
        -32602 => ErrorKind::InvalidParams,
        _ => panic!("unlisted error fixture"),
    };
    let data = sc_view::error::ViewError {
        kind,
        message: message.into(),
        session: Some(query.session),
        key: None,
        retry: None,
    };
    let frame=encode_frame(&Frame{kind:FrameKind::Json,request_id:8,payload:serde_json::to_vec(&json!({"jsonrpc":"2.0","id":"8","error":{"code":code,"message":message,"data":data}})).unwrap()},&limits).unwrap();
    decoder.feed(&frame).unwrap().pop().unwrap().1.unwrap_err()
}
pub(crate) fn errors_and_routing(client: &Client) {
    use sc_view::RequestId;
    let mut events = Events::new(client, key().session, Instant::now()).unwrap();
    apply(
        &mut events,
        client,
        page(
            vec![record(
                1,
                json!({"kind":"diagnostic_preview","diagnostic":diagnostic(0)}),
            )],
            0,
            1,
        ),
        1,
    );
    let query = ObservationsQuery {
        session: key().session,
        after: 1,
        limit: 1,
    };
    let pending = Pending {
        request: RequestId(8),
        query,
        owner: events.owner,
    };
    events.pending = Some(pending);
    let error = server_error(query, -32007, "observation capture is busy");
    events.response(client, RequestId(7), Err(error.clone()));
    assert_eq!(events.pending, Some(pending));
    assert!(matches!(events.issue, Issue::None));
    events.response(client, RequestId(8), Err(error));
    let Issue::Error(error) = &events.issue else {
        panic!("real charged observation error missing")
    };
    assert_eq!(error.kind, ErrorKind::Busy);
    assert_eq!(error.kind.code(), -32007);
    assert_eq!(error.message, "observation capture is busy");
    assert!(!events.stopped);
    assert_eq!(events.after, 1);
    events.pending = Some(pending);
    events.response(
        client,
        RequestId(8),
        Err(server_error(
            query,
            -32602,
            "observation cursor is ahead of the retained cut",
        )),
    );
    assert!(events.stopped);
    assert_eq!(events.bank().rows[0].receipt(), Some(Receipt::Stopped));
    let Issue::Error(error) = &events.issue else {
        panic!("protocol error details missing")
    };
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert_eq!(
        error.message,
        "observation cursor is ahead of the retained cut"
    );
    assert_eq!(events.after, 1);
    let mut unavailable = Attachment::Initializing;
    unavailable.attach(
        client,
        SessionStatus::query_only(key().session, Some(key())),
        Instant::now(),
    );
    assert!(matches!(unavailable, Attachment::Unavailable));
    assert!(unavailable.pending().is_none());
}
pub(crate) fn make_due(attachment: &mut Attachment) {
    let Attachment::Ready(events) = attachment else {
        panic!("attached observations")
    };
    events.next = Instant::now();
}
pub(crate) fn queued_fixture(
    client: &Client,
    attachment: &mut Attachment,
) -> (sc_view::RequestId, ViewReply) {
    let mut events = Events::new(client, key().session, Instant::now()).unwrap();
    let request = sc_view::RequestId(5000);
    let query = ObservationsQuery {
        session: key().session,
        after: 0,
        limit: 3,
    };
    events.pending = Some(Pending {
        request,
        query,
        owner: events.owner,
    });
    let mut value = page(
        vec![
            record(
                1,
                json!({"kind":"diagnostic_preview","diagnostic":diagnostic(0)}),
            ),
            record(
                2,
                json!({"kind":"accepted_diagnostic","diagnostic":diagnostic(0),"disposition":"reported","final_severity":"warning"}),
            ),
            json!({"sequence":3,"attempt":null,"step":"","step_truncated":false,"view":null,"body":{"kind":"gap","first":3,"last":3}}),
        ],
        0,
        3,
    );
    value["current"] = current(2, 3, 10);
    value["current"]["key"]["epoch"] = json!(9);
    *attachment = Attachment::Ready(events);
    (
        request,
        ViewReply::Observations(raw(value, 3, &Limits::default())),
    )
}
pub(crate) fn actual_raw_owner_overlap(client: &mut Client, session: sc_view::SessionId) {
    use sc_view::client::ClientEvent;
    use std::time::Duration;
    let mut events = Events::new(client, session, Instant::now()).unwrap();
    let query = ObservationsQuery {
        session,
        after: 0,
        limit: 1,
    };
    let request = client
        .submit(&sc_view::request::Request::ObservationsQuery(query))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let raw = loop {
        let mut found = None;
        for event in client.poll() {
            match event {
                ClientEvent::Response {
                    request: actual,
                    reply,
                } if actual == request => {
                    let ViewReply::Observations(raw) = reply.unwrap() else {
                        panic!("actual observations")
                    };
                    found = Some(raw);
                }
                ClientEvent::Disconnected(error) => panic!("{error:?}"),
                ClientEvent::Response { .. } => {}
            }
        }
        if let Some(raw) = found {
            break raw;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };
    let held = raw.clone();
    let charged = client.retained_bytes();
    client.release_completed(request);
    assert_eq!(
        client.retained_bytes(),
        charged,
        "cache release refunded an actual held raw owner"
    );
    let (accepted, measured) = sc_alloc_probe::measure_peak(|| events.consume(client, &raw, query));
    assert!(accepted);
    assert!(measured.valid && measured.live_bytes == 0, "{measured:?}");
    assert!(events.credit_held && events.decoded_released);
    assert_eq!(
        client.retained_bytes(),
        charged,
        "temporary handler credit did not refund after backing destruction"
    );
    drop(raw);
    assert_eq!(
        client.retained_bytes(),
        charged,
        "first raw clone refunded held backing"
    );
    drop(held);
    assert!(
        client.retained_bytes() < charged,
        "last actual raw owner retained its credit"
    );
}
pub(crate) fn gaps_and_eviction(client: &Client) {
    let mut events = Events::new(client, key().session, Instant::now()).unwrap();
    apply(
        &mut events,
        client,
        page(
            vec![record(
                1,
                json!({"kind":"diagnostic_preview","diagnostic":diagnostic(0)}),
            )],
            0,
            1,
        ),
        1,
    );
    let gap = json!({"sequence":3,"attempt":null,"step":"","step_truncated":false,"view":null,"body":{"kind":"gap","first":2,"last":3}});
    let mut cut = page(vec![gap], 1, 4);
    cut["first_sequence"] = json!(4);
    cut["dropped_before"] = json!(3);
    apply(&mut events, client, cut, 1);
    assert_eq!(events.after, 3);
    assert_eq!(events.bank().rows[0].receipt(), Some(Receipt::Lost));
    assert_eq!(events.bank().rows[1].gap(), Some((2, 3)));
    assert_eq!(events.bank().omitted, 0);
    let final_record = record(
        4,
        json!({"kind":"accepted_diagnostic","diagnostic":diagnostic(0),"disposition":"suppressed","final_severity":null}),
    );
    let mut final_page = page(vec![final_record], 3, 4);
    final_page["first_sequence"] = json!(4);
    final_page["dropped_before"] = json!(3);
    apply(&mut events, client, final_page, 1);
    assert_eq!(
        events.bank().rows[0].final_disposition(),
        Some((DiagnosticDisposition::Suppressed, None))
    );
    let capacity = events.capacity;
    for sequence in 5..=5 + capacity as u64 {
        apply(
            &mut events,
            client,
            page(
                vec![record(
                    sequence,
                    json!({"kind":"accepted_diagnostic","diagnostic":diagnostic(u32::try_from(sequence).unwrap()),"disposition":"reported","final_severity":"note"}),
                )],
                sequence - 1,
                sequence,
            ),
            1,
        );
    }
    assert_eq!(events.bank().omitted, 3);
    assert_eq!(events.bank().rows.len(), capacity);
    assert_eq!(events.bank().rows[0].first_seen, 6);
    assert_eq!(
        events.bank().rows[0].gap(),
        None,
        "GUI eviction fabricated a server range"
    );
}

pub(crate) fn duplicate_previews_preserve_receipt_availability(client: &Client) {
    for receipt in [Receipt::Lost, Receipt::Ended, Receipt::Disconnected] {
        let mut events = Events::new(client, key().session, Instant::now()).unwrap();
        apply(
            &mut events,
            client,
            page(
                vec![record(
                    1,
                    json!({"kind":"diagnostic_preview","diagnostic":diagnostic(0)}),
                )],
                0,
                1,
            ),
            1,
        );
        match receipt {
            Receipt::Lost => {
                let mut lost = page(
                    vec![
                        json!({"sequence":2,"attempt":null,"step":"","step_truncated":false,"view":null,"body":{"kind":"gap","first":2,"last":2}}),
                    ],
                    1,
                    2,
                );
                lost["first_sequence"] = json!(3);
                lost["dropped_before"] = json!(2);
                apply(&mut events, client, lost, 1);
            }
            Receipt::Ended => {
                let mut ended = page(vec![], 1, 1);
                ended["stream_state"] = json!("exhausted");
                apply(&mut events, client, ended, 1);
            }
            Receipt::Disconnected => events.disconnected(),
            _ => unreachable!(),
        }
        assert_eq!(events.bank().rows[0].receipt(), Some(receipt));
        let after = events.after;
        apply(
            &mut events,
            client,
            page(
                vec![record(
                    after + 1,
                    json!({"kind":"diagnostic_preview","diagnostic":diagnostic(0)}),
                )],
                after,
                after + 1,
            ),
            1,
        );
        let row = &events.bank().rows[0];
        assert_eq!(
            row.receipt(),
            Some(receipt),
            "duplicate preview reset unavailable finality"
        );
        assert_eq!(row.first_seen, 1);
        assert_eq!(row.last_receipt, after + 1);
        assert_eq!(
            row.diagnostic_id(),
            Some((
                key().session,
                DiagnosticId {
                    attempt: 1,
                    origin: DiagnosticOrigin::Env,
                    task: None,
                    seq: 0
                }
            ))
        );
        apply(
            &mut events,
            client,
            page(
                vec![record(
                    after + 2,
                    json!({"kind":"accepted_diagnostic","diagnostic":diagnostic(0),"disposition":"reported","final_severity":"note"}),
                )],
                after + 1,
                after + 2,
            ),
            1,
        );
        assert_eq!(
            events.bank().rows[0].final_disposition(),
            Some((DiagnosticDisposition::Reported, Some(Severity::Note))),
            "actual final failed to resolve unavailable receipt"
        );
    }
}

pub(crate) fn allocation_and_admission(client: &Client) {
    ordered_projection_allocation(client);
    let before = client.retained_bytes();
    let mut events = Events::new(client, key().session, Instant::now()).unwrap();
    let limits = client.negotiated_limits().unwrap();
    let string = usize::try_from(limits.string_bytes).unwrap();
    let capacity = events.capacity;
    let banks = 2 * (std::mem::size_of::<Row>() * capacity + (capacity * 2 + 1) * string);
    assert_eq!(client.retained_bytes() - before, banks as u64);
    assert!(banks <= usize::try_from(limits.transient_bytes).unwrap());
    let raw = maximal_raw(capacity, string, limits, false);
    let query = ObservationsQuery {
        session: key().session,
        after: 0,
        limit: u32::try_from(capacity).unwrap(),
    };
    let credit = decode_credit(raw.raw().len(), capacity, string).unwrap();
    let started = Instant::now();
    let (accepted, measured) = sc_alloc_probe::measure_peak(|| events.consume(client, &raw, query));
    let elapsed = started.elapsed();
    assert!(accepted);
    assert!(measured.valid && measured.live_bytes == 0, "{measured:?}");
    assert!(measured.peak_bytes <= credit, "{measured:?}");
    let error = growth(raw.raw().len() * 10 + 418).unwrap() * 2 + 2 * ERROR_BOX_BYTES;
    assert!(
        measured.peak_bytes <= credit - error,
        "unexpected extra decode backing: {measured:?}"
    );
    assert_eq!(events.after, capacity as u64);
    assert_eq!(
        events.bank().summary(capacity - 1),
        Some("s".repeat(string).as_str())
    );
    assert_eq!(
        events.bank().current_step(),
        Some("s".repeat(string).as_str())
    );
    assert!(
        events.credit_held,
        "temporary decoder backing outlived its credit"
    );
    assert!(
        events.decoded_released,
        "temporary decoder backing escaped the handler"
    );
    assert_eq!(client.retained_bytes() - before, banks as u64);
    let active = events.active;
    let after = events.after;
    let calls = events.decode_calls;
    let available = limits.cache_bytes - client.retained_bytes();
    let blocker = client.reserve_caller_bytes(available).unwrap();
    let (accepted, refused) = sc_alloc_probe::measure_peak(|| events.consume(client, &raw, query));
    assert!(!accepted);
    assert!(refused.valid && refused.live_bytes == 0, "{refused:?}");
    assert!(
        refused.peak_bytes < 256,
        "refusal entered the decoder: {refused:?}"
    );
    assert_eq!(events.decode_calls, calls, "decoder ran before admission");
    assert_eq!((events.active, events.after), (active, after));
    assert_eq!(
        events.bank().summary(capacity - 1),
        Some("s".repeat(string).as_str())
    );
    drop(blocker);
    eprintln!(
        "Row size={} align={} N={capacity} banks={banks} max P={} decode credit={credit} peak={} handler={elapsed:?}; refused peak={}",
        std::mem::size_of::<Row>(),
        std::mem::align_of::<Row>(),
        raw.raw().len(),
        measured.peak_bytes,
        refused.peak_bytes
    );
    drop(events);
    assert_eq!(client.retained_bytes(), before);
}

fn maximal_raw(
    capacity: usize,
    string: usize,
    limits: &Limits,
    distinct: bool,
) -> sc_view::cache::ReplyHandle<sc_view::observation::RawObservationPage> {
    assert!(string >= 10);
    let records=(1..=capacity as u64).map(|sequence| {
        let mut diagnostic=diagnostic(u32::try_from(sequence).unwrap());
        diagnostic["summary"]=json!(if distinct { format!("d{sequence:08}_{}", "s".repeat(string - 10)) } else { "s".repeat(string) });
        let mut record=record(sequence,json!({"kind":"accepted_diagnostic","diagnostic":diagnostic,"disposition":"reported","final_severity":"note"}));
        record["step"]=json!(if distinct { format!("r{sequence:08}_{}", "s".repeat(string - 10)) } else { "s".repeat(string) });
        record
    }).collect();
    let mut value = page(records, 0, capacity as u64);
    value["current"]["step"] = json!("s".repeat(string));
    raw(value, u32::try_from(capacity).unwrap(), limits)
}

pub(crate) fn maximal_attachment(client: &Client, distinct: bool) -> (Attachment, usize, usize) {
    let mut events = Events::new(client, key().session, Instant::now()).unwrap();
    let limits = client.negotiated_limits().unwrap();
    let capacity = events.capacity;
    let string = usize::try_from(limits.string_bytes).unwrap();
    let raw = maximal_raw(capacity, string, limits, distinct);
    assert!(events.consume(
        client,
        &raw,
        ObservationsQuery {
            session: key().session,
            after: 0,
            limit: u32::try_from(capacity).unwrap(),
        }
    ));
    assert_eq!(events.bank().rows.len(), capacity);
    assert_eq!(events.bank().current_step().unwrap().len(), string);
    for index in 0..capacity {
        assert_eq!(events.bank().step(index).len(), string);
        assert_eq!(events.bank().summary(index).unwrap().len(), string);
        if distinct && index > 0 {
            assert_ne!(events.bank().step(index), events.bank().step(index - 1));
            assert_ne!(
                events.bank().summary(index),
                events.bank().summary(index - 1)
            );
            assert_ne!(
                events.bank().step(index),
                events.bank().summary(index).unwrap()
            );
        }
    }
    (Attachment::Ready(events), capacity, string)
}

fn ordered_projection_allocation(client: &Client) {
    let before = client.retained_bytes();
    for forward in [true, false] {
        for summary_present in [false, true] {
            let mut events = Events::new(client, key().session, Instant::now()).unwrap();
            let banks = client.retained_bytes();
            let raw = raw_json(
                &ordered_witness(forward, summary_present),
                5,
                client.negotiated_limits().unwrap(),
            );
            let query = ObservationsQuery {
                session: key().session,
                after: 0,
                limit: 5,
            };
            let (accepted, measured) =
                sc_alloc_probe::measure_peak(|| events.consume(client, &raw, query));
            let bound = decode_credit(raw.raw().len(), 5, 4096).unwrap();
            assert!(accepted);
            assert!(measured.valid && measured.live_bytes == 0, "{measured:?}");
            assert!(measured.peak_bytes <= bound, "{measured:?}");
            assert_current(&events, 1, 10, 10, ObservedStepState::Ok);
            assert_ne!(
                events.bank().current.as_ref().unwrap().key,
                Some(historical_key())
            );
            assert_eq!(events.after, 5);
            assert_eq!(events.bank().rows.len(), 3);
            assert_eq!(events.bank().rows[0].gap(), Some((1, 1)));
            for (index, row) in events.bank().rows.iter().skip(1).enumerate() {
                assert_eq!(
                    row.diagnostic_id(),
                    Some((
                        key().session,
                        DiagnosticId {
                            attempt: 1,
                            origin: DiagnosticOrigin::Env,
                            task: (index == 1).then_some(TaskKey(7)),
                            seq: u32::try_from(index).unwrap()
                        }
                    ))
                );
                assert_eq!(
                    events.bank().summary(index + 1),
                    summary_present.then_some("ordered summary")
                );
                assert_eq!(events.bank().step(index + 1), "db.stats.s1");
                assert_eq!(row.first_seen, index as u64 + 4);
                assert_eq!(row.last_receipt, index as u64 + 4);
            }
            assert_eq!(events.bank().rows[1].receipt(), Some(Receipt::Pending));
            assert_eq!(
                events.bank().rows[2].final_disposition(),
                Some((DiagnosticDisposition::Reported, Some(Severity::Warning)))
            );
            assert!(events.credit_held && events.decoded_released);
            assert_eq!(client.retained_bytes(), banks);
            eprintln!(
                "ordered project kind_first={forward} summary_present={summary_present} P={} bound={bound} measured={measured:?}",
                raw.raw().len()
            );
            drop(events);
            assert_eq!(client.retained_bytes(), before);
        }
    }
}
