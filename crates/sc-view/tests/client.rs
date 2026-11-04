#![cfg(unix)]
#![allow(clippy::unwrap_used, reason = "test fixtures")]
use sc_view::{
    LeaseId, RequestId, SessionId, ViewKey,
    client::{ResponseDecoder, ViewReply},
    error::ErrorKind,
    frame::{Frame, FrameKind, encode_frame},
    limits::Limits,
    request::{LayerKind, Request, TileQuery},
    response::{QueryResult, TileMetadata},
    tile::{Tile, encode_tile},
};
fn key() -> ViewKey {
    ViewKey {
        session: SessionId([3; 16]),
        design: 7,
        generation: 2,
        epoch: 9,
        revision: 0,
    }
}

#[test]
fn properties_reject_wrong_identity_and_inverted_source_bounds() {
    use sc_view::{ObjectId, ObjectKind, request::PropertiesQuery};
    let object = ObjectId {
        kind: ObjectKind::Instance,
        raw: 0,
    };
    let request = Request::PropertiesQuery(PropertiesQuery {
        lease: LeaseId(1),
        key: key(),
        object,
        limit: 1,
        cursor: None,
    });
    let base = serde_json::json!({"key":key(),"data":{"object":object,"geometry":{"availability":"available","bounds":[-50,20,90,70]},"properties":[]},"truncated":false,"next":null});
    for case in 0..10 {
        let mut result = base.clone();
        let detail = match case {
            0 => {
                result["data"]["object"]["raw"] = serde_json::json!(1);
                "property object does not match request"
            }
            1 => {
                result["data"]["object"]["kind"] = serde_json::json!("pin");
                "property object does not match request"
            }
            2 => {
                result["key"]["session"] = serde_json::json!(SessionId([9; 16]));
                "response key does not match request"
            }
            3 => {
                result["key"]["design"] = serde_json::json!(8);
                "response key does not match request"
            }
            4 => {
                result["key"]["generation"] = serde_json::json!(3);
                "response key does not match request"
            }
            5 => {
                result["key"]["epoch"] = serde_json::json!(10);
                "response key does not match request"
            }
            6 => {
                result["key"]["revision"] = serde_json::json!(1);
                "response key does not match request"
            }
            7 => {
                result["data"]["geometry"]["bounds"] = serde_json::json!([90, 20, -50, 70]);
                "selection geometry has inverted bounds"
            }
            8 => {
                result["data"]["geometry"]["bounds"] = serde_json::json!([-50, 70, 90, 20]);
                "selection geometry has inverted bounds"
            }
            _ => {
                result["data"]["properties"] = serde_json::json!([{"property":"status","value":"placed"},{"property":"status","value":"fixed"}]);
                "response page exceeds requested limit"
            }
        };
        let limits = Limits::default();
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder.expect(RequestId(2), &request).unwrap();
        let bytes = encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 2,
                payload: serde_json::to_vec(
                    &serde_json::json!({"jsonrpc":"2.0","id":"2","result":result}),
                )
                .unwrap(),
            },
            &limits,
        )
        .unwrap();
        let error = decoder.feed(&bytes).unwrap_err();
        assert_eq!(
            error.kind,
            if case == 9 {
                ErrorKind::ResourceExhausted
            } else {
                ErrorKind::InvalidRequest
            },
            "case {case}: {error:?}"
        );
        assert_eq!(error.message, detail, "case {case}");
    }
}
fn query() -> Request {
    Request::TileQuery(TileQuery {
        bounds: sc_view::request::TileBounds::Clipped,
        lease: LeaseId(1),
        key: key(),
        rect: sc_core::geom::Rect {
            lo: sc_core::geom::Point { x: -9, y: 2 },
            hi: sc_core::geom::Point { x: 50, y: 90 },
        },
        lod: 0,
        min_area: 0,
        layers: vec![LayerKind::Instances],
        max_records: 4,
    })
}
fn halves() -> (Vec<u8>, Vec<u8>) {
    let limits = Limits::default();
    let metadata = QueryResult {
        key: key(),
        data: TileMetadata {
            tile_id: 17,
            unavailable_layers: vec![],
            technology_layers: vec![],
        },
        truncated: false,
        next: None,
    };
    let json = serde_json::json!({"jsonrpc":"2.0","id":"2","result":metadata});
    let metadata_frame = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 2,
            payload: serde_json::to_vec(&json).unwrap(),
        },
        &limits,
    )
    .unwrap();
    let tile_frame = encode_frame(
        &Frame {
            kind: FrameKind::Tile,
            request_id: 2,
            payload: encode_tile(
                &Tile {
                    key: key(),
                    tile_id: 17,
                    lod: 0,
                    records: vec![],
                    label_pool: vec![],
                },
                &limits,
            )
            .unwrap(),
        },
        &limits,
    )
    .unwrap();
    (metadata_frame, tile_frame)
}
#[test]
fn every_boundary_requires_one_correlated_complete_pair() {
    let (a, b) = halves();
    let bytes = [a, b].concat();
    for split in 0..=bytes.len() {
        let mut d = ResponseDecoder::new(Limits::default()).unwrap();
        d.expect(RequestId(2), &query()).unwrap();
        let mut out = d.feed(&bytes[..split]).unwrap();
        out.extend(d.feed(&bytes[split..]).unwrap());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, RequestId(2));
        let ViewReply::Tile(t) = &out[0].1.as_ref().unwrap() else {
            panic!("wrong family")
        };
        assert_eq!(t.tile_id, 17);
        assert_eq!(t.metadata.key, key());
        d.finish().unwrap();
    }
}
#[test]
fn missing_binary_at_eof_never_emits_partial_reply() {
    let (a, _) = halves();
    let mut d = ResponseDecoder::new(Limits::default()).unwrap();
    d.expect(RequestId(2), &query()).unwrap();
    assert!(d.feed(&a).unwrap().is_empty());
    let e = d.finish().unwrap_err();
    assert_eq!(e.kind, ErrorKind::Parse);
    assert_eq!(e.message, "incomplete tile response at EOF");
}
#[test]
fn response_envelopes_reject_duplicate_unknown_and_mismatched_ids() {
    for (json, message) in [
        (
            r#"{"jsonrpc":"2.0","id":"2","result":null,"extra":1}"#,
            "unknown or duplicate response field",
        ),
        (
            r#"{"jsonrpc":"2.0","id":"2","id":"2","result":null}"#,
            "unknown or duplicate response field",
        ),
        (
            r#"{"jsonrpc":"2.0","id":"02","result":null}"#,
            "JSON id does not match frame request id",
        ),
    ] {
        let e = sc_view::rpc::decode_response(json.as_bytes(), 2, &Limits::default()).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidRequest);
        assert_eq!(e.message, message);
    }
}
#[test]
fn unknown_id_is_not_a_notification() {
    let (a, _) = halves();
    let mut d = ResponseDecoder::new(Limits::default()).unwrap();
    let e = d.feed(&a).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidRequest);
    assert_eq!(e.message, "response has unknown request id 2");
}
#[test]
fn mismatched_tile_identity_and_each_key_field_are_rejected() {
    let (a, b) = halves();
    for (offset, message) in [
        (24 + 44, "tile id does not match metadata"),
        (24, "tile key does not match request and metadata"),
        (24 + 16, "tile key does not match request and metadata"),
        (24 + 24, "tile key does not match request and metadata"),
        (24 + 28, "tile key does not match request and metadata"),
        (24 + 36, "tile key does not match request and metadata"),
    ] {
        let mut wrong = b.clone();
        wrong[offset] ^= 1;
        let mut d = ResponseDecoder::new(Limits::default()).unwrap();
        d.expect(RequestId(2), &query()).unwrap();
        assert!(d.feed(&a).unwrap().is_empty());
        let e = d.feed(&wrong).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidRequest);
        assert_eq!(e.message, message);
    }
}
#[test]
fn reordered_independent_pairs_and_duplicate_completion_are_correlated() {
    let (a, b) = halves();
    let mut third_metadata = a.clone();
    let mut third_tile = b.clone();
    third_metadata[16..24].copy_from_slice(&3u64.to_le_bytes());
    let text = String::from_utf8(third_metadata[24..].to_vec())
        .unwrap()
        .replace("\"id\":\"2\"", "\"id\":\"3\"");
    third_metadata.truncate(24);
    third_metadata.extend_from_slice(text.as_bytes());
    third_tile[16..24].copy_from_slice(&3u64.to_le_bytes());
    let mut d = ResponseDecoder::new(Limits::default()).unwrap();
    d.expect(RequestId(2), &query()).unwrap();
    d.expect(RequestId(3), &query()).unwrap();
    assert!(d.feed(&a).unwrap().is_empty());
    assert!(d.feed(&third_metadata).unwrap().is_empty());
    assert_eq!(d.feed(&third_tile).unwrap()[0].0, RequestId(3));
    assert_eq!(d.feed(&b).unwrap()[0].0, RequestId(2));
    let error = d.feed(&b).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
    assert_eq!(error.message, "response has unknown request id 2");
}
#[test]
fn typed_error_preserves_session_key_and_retry_and_null_id_failure() {
    use sc_view::error::{Retry, ViewError};
    let mut error = ViewError::new(ErrorKind::LeaseExpired, "lease expired").with_key(key());
    error.retry = Some(Retry {
        retryable: false,
        after_ms: None,
    });
    for id in [0, 2] {
        let json = serde_json::json!({"jsonrpc":"2.0","id":if id==0{serde_json::Value::Null}else{serde_json::json!(id.to_string())},"error":{"code":error.kind.code(),"message":error.message,"data":error}});
        let payload = serde_json::to_vec(&json).unwrap();
        let sc_view::rpc::Response::Failure(actual) =
            sc_view::rpc::decode_response(&payload, id, &Limits::default()).unwrap()
        else {
            panic!("failure lost")
        };
        assert_eq!(actual, error);
    }
}

#[global_allocator]
static ALLOC: sc_alloc_probe::Counting = sc_alloc_probe::Counting::new();
#[test]
fn hostile_response_json_does_not_build_an_uncharged_generic_tree() {
    let entries = vec![r#"{"a":{}}"#; 2000].join(",");
    let payload = format!(r#"{{"jsonrpc":"2.0","id":"2","result":[{entries}]}}"#).into_bytes();
    let bound = payload.len() * 16 + 4096;
    let frame = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 2,
            payload,
        },
        &Limits::default(),
    )
    .unwrap();
    let ((), measurement) = sc_alloc_probe::measure_peak(|| {
        let mut decoder = ResponseDecoder::new(Limits::default()).unwrap();
        decoder.expect(RequestId(2), &query()).unwrap();
        let error = decoder.feed(&frame).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidRequest);
    });
    assert!(measurement.valid, "{measurement:?}");
    assert!(
        measurement.peak_bytes <= bound,
        "{measurement:?}; reserved {bound}"
    );
}

#[test]
fn acquired_lease_must_keep_the_handshake_session() {
    use sc_view::{
        request::{AcquireLatest, Hello, Version},
        response::{HelloResponse, Lease},
    };
    let limits = Limits::default();
    let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
    decoder
        .expect(
            RequestId(1),
            &Request::Hello(Hello {
                version: Version::CURRENT,
            }),
        )
        .unwrap();
    let hello = HelloResponse {
        version: Version::CURRENT,
        status: sc_view::response::SessionStatus::query_only(key().session, Some(key())),
        limits: limits.clone(),
        timing: sc_view::timing::TimingCapability {
            configuration: None,
            positive_analysis: false,
        },
    };
    let frame = |id: u64, result: serde_json::Value| {
        encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: id,
                payload: serde_json::to_vec(
                    &serde_json::json!({"jsonrpc":"2.0","id":id.to_string(),"result":result}),
                )
                .unwrap(),
            },
            &limits,
        )
        .unwrap()
    };
    assert_eq!(
        decoder
            .feed(&frame(1, serde_json::to_value(hello).unwrap()))
            .unwrap()
            .len(),
        1
    );
    decoder
        .expect(RequestId(2), &Request::AcquireLatest(AcquireLatest {}))
        .unwrap();
    let mut foreign = key();
    foreign.session = SessionId([9; 16]);
    let bytes = frame(
        2,
        serde_json::to_value(Lease {
            lease: LeaseId(1),
            key: foreign,
            idle_ms: 60000,
        })
        .unwrap(),
    );
    let error = decoder.feed(&bytes).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
    assert_eq!(error.message, "lease session does not match hello");
}
