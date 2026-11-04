#![cfg(unix)]
#![allow(clippy::unwrap_used, reason = "strict wire fixtures")]
use sc_view::{
    LeaseId, RequestId, SessionId, ViewKey,
    client::{ResponseDecoder, ViewReply},
    frame::{Frame, FrameKind, encode_frame},
    limits::Limits,
    request::{Hello, HistoryQuery, Request, Version},
};
use serde_json::{Value, json};

fn key() -> ViewKey {
    ViewKey {
        session: SessionId([7; 16]),
        design: 1,
        generation: 2,
        epoch: 3,
        revision: 4,
    }
}
fn response(id: u64, result: Value) -> Vec<u8> {
    let mut envelope = json!({"jsonrpc":"2.0","id":id.to_string()});
    envelope["result"] = result;
    encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: id,
            payload: serde_json::to_vec(&envelope).unwrap(),
        },
        &Limits::default(),
    )
    .unwrap()
}
fn decoder(limit: u32) -> ResponseDecoder {
    let mut d = ResponseDecoder::new(Limits::default()).unwrap();
    d.expect(
        RequestId(1),
        &Request::Hello(Hello {
            version: Version::CURRENT,
        }),
    )
    .unwrap();
    d.feed(&response(1, json!({"version":Version::CURRENT,"status":sc_view::response::SessionStatus::query_only(key().session,Some(key())),"limits":Limits::default(),"timing":{"configuration":null,"positive_analysis":false}}))).unwrap();
    d.expect(
        RequestId(2),
        &Request::HistoryQuery(HistoryQuery {
            lease: LeaseId(1),
            key: key(),
            limit,
            cursor: None,
        }),
    )
    .unwrap();
    d
}

#[test]
fn history_success_is_a_closed_correlated_family() {
    let value = json!({"key":key(),"data":[{"label":"first","epoch":1,"applied":true}],"next":"continuation","truncated":true});
    let replies = decoder(1)
        .feed(&response(2, value))
        .expect("valid history success must decode");
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].0, RequestId(2));
    assert!(
        replies[0].1.is_ok(),
        "valid history was rejected: {:?}",
        replies[0].1
    );
    assert_eq!(replies[0].1.as_ref().unwrap().key(), Some(key()));
    assert!(!matches!(replies[0].1, Ok(ViewReply::Hierarchy(_))));
}

fn success(rows: Value, next: Value, truncated: bool) -> Value {
    let mut value = json!({"key":key(),"data":null,"next":null,"truncated":truncated});
    value["data"] = rows;
    value["next"] = next;
    value
}
#[test]
fn history_rows_are_required_closed_and_scalar_typed() {
    for bad in [
        json!({"epoch":1,"applied":true}),
        json!({"label":"a","applied":true}),
        json!({"label":"a","epoch":1}),
        json!({"label":null,"epoch":1,"applied":true}),
        json!({"label":"a","epoch":null,"applied":true}),
        json!({"label":"a","epoch":1,"applied":null}),
        json!({"label":4,"epoch":1,"applied":true}),
        json!({"label":"a","epoch":-1,"applied":true}),
        json!({"label":"a","epoch":1.5,"applied":true}),
        json!({"label":"a","epoch":1,"applied":"true"}),
        json!({"label":"a","epoch":1,"applied":true,"command":"invented"}),
    ] {
        let error = decoder(2)
            .feed(&response(2, success(json!([bad]), Value::Null, false)))
            .unwrap_err();
        assert_eq!(error.kind, sc_view::error::ErrorKind::InvalidRequest);
        assert!(
            error.message.contains("invalid response result"),
            "{error:?}"
        );
    }
    let replies = decoder(2)
        .feed(&response(
            2,
            success(
                json!([
                    {"label":"","epoch":0,"applied":true},
                    {"label":"é\n","epoch":0,"applied":false}
                ]),
                Value::Null,
                false,
            ),
        ))
        .unwrap();
    let Ok(ViewReply::History(page)) = &replies[0].1 else {
        panic!("history family")
    };
    assert_eq!(
        (
            page.data[0].label.as_str(),
            page.data[0].epoch,
            page.data[0].applied
        ),
        ("", 0, true)
    );
    assert_eq!(
        (
            page.data[1].label.as_str(),
            page.data[1].epoch,
            page.data[1].applied
        ),
        ("é\n", 0, false)
    );
}
#[test]
fn history_rejects_wrong_identity_pagination_and_applied_order() {
    let row = json!({"label":"first","epoch":1,"applied":true});
    let good = success(json!([row.clone()]), Value::Null, false);
    for (value, detail, kind) in [
        (
            json!({"key":ViewKey{revision:99,..key()},"data":[row.clone()],"next":null,"truncated":false}),
            "key",
            sc_view::error::ErrorKind::InvalidRequest,
        ),
        (
            success(json!([row.clone(), row.clone()]), Value::Null, false),
            "requested limit",
            sc_view::error::ErrorKind::ResourceExhausted,
        ),
        (
            success(json!([row.clone()]), Value::Null, true),
            "pagination",
            sc_view::error::ErrorKind::InvalidRequest,
        ),
        (
            success(json!([row.clone()]), json!("next"), false),
            "pagination",
            sc_view::error::ErrorKind::InvalidRequest,
        ),
        (
            success(json!([]), json!("next"), true),
            "pagination",
            sc_view::error::ErrorKind::InvalidRequest,
        ),
        (
            success(
                json!([{"label":"a".repeat(4097),"epoch":1,"applied":true}]),
                Value::Null,
                false,
            ),
            "string limit",
            sc_view::error::ErrorKind::ResourceExhausted,
        ),
        (
            success(json!([row.clone()]), json!("x".repeat(4097)), true),
            "string limit",
            sc_view::error::ErrorKind::ResourceExhausted,
        ),
        (
            success(json!({"properties":[]}), Value::Null, false),
            "invalid response result",
            sc_view::error::ErrorKind::InvalidRequest,
        ),
    ] {
        let error = decoder(1).feed(&response(2, value)).unwrap_err();
        assert_eq!(error.kind, kind);
        assert!(error.message.contains(detail), "{error:?}");
    }
    let wrong_order = success(
        json!([
            {"label":"redo","epoch":2,"applied":false},{"label":"applied","epoch":1,"applied":true}
        ]),
        Value::Null,
        false,
    );
    let error = decoder(2).feed(&response(2, wrong_order)).unwrap_err();
    assert_eq!(error.kind, sc_view::error::ErrorKind::InvalidRequest);
    assert!(error.message.contains("applied rows"));
    let error = decoder(1).feed(&response(3, good)).unwrap_err();
    assert_eq!(error.kind, sc_view::error::ErrorKind::InvalidRequest);
    assert!(error.message.contains("id"));
}

#[global_allocator]
static ALLOC: sc_alloc_probe::Counting = sc_alloc_probe::Counting::new();
#[test]
fn history_typed_owner_and_parser_fit_existing_admission() {
    for labels in [
        vec![format!("{}abcd", "\n\u{202e}é".repeat(682)); 2],
        vec![String::new(); 1024],
    ] {
        let rows: Vec<_> = labels
            .iter()
            .map(|label| json!({"label":label,"epoch":0,"applied":true}))
            .collect();
        let wire = response(2, success(json!(rows), Value::Null, false));
        let p = wire.len() - sc_view::frame::HEADER_BYTES;
        let (owner, measured) = sc_alloc_probe::measure_peak(|| {
            let mut d = decoder(u32::try_from(labels.len()).unwrap());
            let replies = d.feed(&wire).unwrap();
            let Ok(ViewReply::History(page)) = &replies[0].1 else {
                panic!("history family")
            };
            assert_eq!(page.data.len(), labels.len());
            assert_eq!(page.data[0].label, labels[0]);
            let owner = std::mem::size_of_val(&**page)
                + page.data.capacity() * std::mem::size_of::<sc_view::response::HistoryEntry>()
                + page
                    .data
                    .iter()
                    .map(|row| row.label.capacity())
                    .sum::<usize>();
            drop(replies);
            drop(d);
            owner
        });
        assert!(measured.valid, "{measured:?}");
        assert_eq!(measured.live_bytes, 0);
        assert!(measured.peak_bytes <= 16 * p + 4096, "P={p} {measured:?}");
        assert!(owner < 16 * p + 4096);
        eprintln!(
            "history typed rows={} P={p} admitted={} measured_peak={} measured_live={} value_backing={owner} row_layout={} page_layout={}",
            labels.len(),
            16 * p + 4096,
            measured.peak_bytes,
            measured.live_bytes,
            std::mem::size_of::<sc_view::response::HistoryEntry>(),
            std::mem::size_of::<sc_view::response::QueryResult<Vec<sc_view::response::HistoryEntry>>>(
            )
        );
    }
}

#[test]
fn history_protocol_15_peers_fail_explicitly() {
    use sc_view::Validate as _;
    let error = Version { major: 1, minor: 5 }
        .validate(&Limits::default())
        .unwrap_err();
    assert_eq!(error.kind, sc_view::error::ErrorKind::IncompatibleProtocol);
    assert_eq!(error.message, "version 1.5 is unsupported; expected 1.10");
}
