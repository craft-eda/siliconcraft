use sc_alloc_probe::Counting;
use sc_view::{error::ErrorKind, frame::FrameDecoder, limits::Limits, tile::decode_tile};

#[global_allocator]
static ALLOC: Counting = Counting::new();

#[cfg(unix)]
#[allow(clippy::unwrap_used, reason = "trusted allocation fixture setup")]
fn measure_metric_refusal(
    limits: &Limits,
    request: &sc_view::request::Request,
    metrics: &str,
    label: &str,
) {
    use sc_view::{
        RequestId,
        client::ResponseDecoder,
        frame::{Frame, FrameKind, encode_frame},
    };
    let payload = format!(r#"{{"jsonrpc":"2.0","id":"2","result":{{"key":null,"command_state":null,"outcome":"rejected","recovery":"not_needed","readiness":"unavailable","publication":"detached","report":{{"availability":"available","data":{{"output":null,"diagnostics":[],"metrics":{metrics}}}}}}}}}"#).into_bytes();
    assert!(payload.windows(2).any(|bytes| bytes == [0xc2, 0x85]));
    assert!(!metrics.contains(r"\u0085"));
    let payload_bytes = payload.len();
    let wire = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 2,
            payload,
        },
        limits,
    )
    .unwrap();
    let ((), measured) = sc_alloc_probe::measure_peak(|| {
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder.expect(RequestId(2), request).unwrap();
        let Err(error) = decoder.feed(&wire) else {
            panic!("{label}: accepted malformed metrics");
        };
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert_eq!(error.message, "invalid command metrics");
        drop(error);
        drop(decoder);
    });
    assert!(measured.valid, "{label}: {measured:?}");
    assert_eq!(measured.live_bytes, 0, "{label}");
    // Same existing payload/scratch bound, including decoder/error bookkeeping.
    assert!(
        measured.peak_bytes < payload_bytes * 6 + 4096,
        "{label}: {measured:?}"
    );
    eprintln!(
        "unicode metric {label} P={payload_bytes} peak={} live={}",
        measured.peak_bytes, measured.live_bytes
    );
}

#[cfg(unix)]
#[allow(clippy::unwrap_used, reason = "trusted allocation fixture setup")]
#[expect(
    clippy::too_many_lines,
    reason = "one allocator witness keeps fixture setup and measurement together"
)]
fn measure_retained_tile(limits: &Limits) {
    use sc_view::{
        ObjectId, ObjectKind, RequestId, SessionId, ViewKey,
        client::{ResponseDecoder, ViewReply},
        frame::{Frame, FrameKind, encode_frame},
        request::{LayerKind, Request, TileBounds, TileQuery},
        response::{QueryResult, TileMetadata},
        tile::{RecordValue, Tile, TileRecord, encode_tile},
    };
    let key = ViewKey {
        session: SessionId([9; 16]),
        design: 1,
        generation: 0,
        epoch: 1,
        revision: 0,
    };
    let request = Request::TileQuery(TileQuery {
        lease: sc_view::LeaseId(1),
        key,
        rect: sc_core::geom::Rect::new(
            sc_core::geom::Point { x: 0, y: 0 },
            sc_core::geom::Point { x: 100, y: 100 },
        ),
        lod: 2,
        min_area: 0,
        bounds: TileBounds::Source,
        layers: vec![LayerKind::Instances],
        max_records: 4097,
    });
    let metadata = QueryResult {
        key,
        data: TileMetadata {
            tile_id: 42,
            unavailable_layers: vec![],
            technology_layers: vec![],
        },
        truncated: false,
        next: None,
    };
    let payload =
        serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":metadata}))
            .unwrap();
    let metadata_bytes = payload.len();
    let metadata_frame = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 2,
            payload,
        },
        limits,
    )
    .unwrap();
    let record = TileRecord {
        layer: LayerKind::Instances,
        object: Some(ObjectId {
            kind: ObjectKind::Instance,
            raw: 7,
        }),
        coordinates: [1, 2, 9, 10],
        value: RecordValue::Rectangle,
    };
    let tile = Tile {
        key,
        tile_id: 42,
        lod: 2,
        records: vec![record; 4097],
        label_pool: vec![],
    };
    let payload = encode_tile(&tile, limits).unwrap();
    let payload_bytes = payload.len();
    let tile_frame = encode_frame(
        &Frame {
            kind: FrameKind::Tile,
            request_id: 2,
            payload,
        },
        limits,
    )
    .unwrap();
    let ((live, records_bytes), measured) = sc_alloc_probe::measure_peak(|| {
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder.expect(RequestId(2), &request).unwrap();
        assert!(decoder.feed(&metadata_frame).unwrap().is_empty());
        let events = decoder.feed(&tile_frame).unwrap();
        let Ok(ViewReply::Tile(reply)) = &events[0].1 else {
            panic!("expected tile response")
        };
        assert_eq!(reply.tile.records.len(), 4097);
        assert!(
            reply.tile.records.capacity() > reply.tile.records.len(),
            "fixture crosses Vec growth boundary"
        );
        let records_bytes = reply.tile.records.capacity() * std::mem::size_of::<TileRecord>();
        drop(decoder);
        let live = sc_alloc_probe::current_live_bytes().unwrap();
        assert!(
            live >= records_bytes,
            "live backing must include all allocated record capacity"
        );
        assert!(
            live <= records_bytes + metadata_bytes * 16 + 16_384,
            "unexpected retained backing: live={live} records={records_bytes}"
        );
        drop(events);
        (live, records_bytes)
    });
    assert!(measured.valid, "{measured:?}");
    assert_eq!(measured.live_bytes, 0);
    assert!(
        measured.peak_bytes < payload_bytes * 16 + metadata_bytes * 16 + 32_768,
        "{measured:?}"
    );
    eprintln!(
        "retained tile payload={payload_bytes} records={records_bytes} live={live} peak={}",
        measured.peak_bytes
    );
}

// One test in this binary: allocation counters are global to the process.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one allocation witness serializes measurements under the process global allocator"
)]
fn hostile_inputs_and_completed_batches_have_bounded_allocations() {
    let limits = Limits::default();
    #[cfg(unix)]
    measure_retained_tile(&limits);
    let oversized = *b"SCVW\x01\0\0\0\x02\0\0\0\xff\xff\xff\xff\0\0\0\0\0\0\0\0";
    let mut decoder = FrameDecoder::new(&limits);
    ALLOC.reset();
    let error = decoder.feed(&oversized).unwrap_err();
    let total = ALLOC.total();
    let largest = ALLOC.largest();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("payload"));
    assert!(total < 1024, "oversized header requested {total} bytes");
    assert!(
        largest < 1024,
        "oversized header requested one allocation of {largest} bytes"
    );

    let empty_frame = b"SCVW\x01\0\0\0\x02\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    let batch = empty_frame.repeat(10_000);
    let mut decoder = FrameDecoder::new(&limits);
    ALLOC.reset();
    let error = match decoder.feed(&batch) {
        Err(error) => error,
        Ok(frames) => panic!("accepted {} frames", frames.len()),
    };
    let total = ALLOC.total();
    let largest = ALLOC.largest();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("batch"));
    assert!(total < 4096, "tiny-frame batch requested {total} bytes");
    assert!(
        largest < 2048,
        "tiny-frame batch requested one allocation of {largest} bytes"
    );

    // Empty labels maximize the number of pool entries for a given byte length.
    let pool_len = 131_072_usize;
    let mut tile = vec![0_u8; 64 + pool_len];
    tile[60..64].copy_from_slice(&131_072_u32.to_le_bytes());
    ALLOC.reset();
    let tile_result = decode_tile(&tile, &limits).unwrap();
    let total = ALLOC.total();
    let largest = ALLOC.largest();
    assert_eq!(tile_result.label_pool.len(), pool_len);
    assert!(total <= pool_len * 16, "label pool requested {total} bytes");
    assert!(
        largest <= pool_len * 4,
        "label pool requested one allocation of {largest} bytes"
    );

    #[cfg(unix)]
    {
        use sc_view::{
            RequestId, SessionId, ViewKey,
            client::ResponseDecoder,
            frame::{Frame, FrameKind, encode_frame},
            request::{CommandRequest, Request},
        };
        let key = ViewKey {
            session: SessionId([4; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let payload = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":{"key":null,"command_state":null,"outcome":"rejected","recovery":"not_needed","readiness":"unavailable","publication":"detached","report":{"availability":"available","data":{"output":vec![true; 20_000],"diagnostics":[],"metrics":[]}}}})).unwrap();
        let payload_bytes = payload.len();
        let wire = encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 2,
                payload,
            },
            &limits,
        )
        .unwrap();
        let request = Request::CommandRequest(CommandRequest {
            expected: key,
            registry_id: "db.stats".into(),
            params: serde_json::json!({}),
            knob_overrides: std::collections::BTreeMap::default(),
        });
        let ((), measured) = sc_alloc_probe::measure_peak(|| {
            let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
            decoder.expect(RequestId(2), &request).unwrap();
            let response = decoder.feed(&wire).unwrap();
            assert!(matches!(
                &response[0].1,
                Ok(sc_view::client::ViewReply::Command(_))
            ));
            drop(response);
            drop(decoder);
        });
        assert!(measured.valid, "{measured:?}");
        assert_eq!(measured.live_bytes, 0);
        assert!(measured.peak_bytes > payload_bytes);
        assert!(
            measured.peak_bytes < payload_bytes + 16_384,
            "report tree was materialized: {measured:?}"
        );
        eprintln!(
            "raw command array input={payload_bytes}, measured peak={}, final live={}",
            measured.peak_bytes, measured.live_bytes
        );

        for (label, metrics, valid) in [
            (
                "rows",
                format!(
                    "[{}]",
                    std::iter::repeat_n(
                        r#"{"step":"s","seq":0,"iter":7,"name":"m","value":0.0}"#,
                        4096
                    )
                    .collect::<Vec<_>>()
                    .join(",")
                ),
                true,
            ),
            (
                "escaped",
                format!(
                    r#"[{{"step":"s","seq":0,"iter":null,"name":"{}","value":0.0}}]"#,
                    r#"\u96ea\"\\\n"#.repeat(16_384)
                ),
                true,
            ),
            (
                "unknown_field",
                format!(r#"[{{"{}":0}}]"#, "x".repeat(262_144)),
                false,
            ),
            (
                "escaped_wrong_type",
                format!(
                    r#"[{{"step":"s","seq":"{}","iter":null,"name":"m","value":0.0}}]"#,
                    r"\u96ea".repeat(16_384)
                ),
                false,
            ),
            (
                "malformed",
                format!(
                    r#"[{{"step":"{}","seq":0,"iter":null,"name":"m","value":false}}]"#,
                    r"\u96ea".repeat(16_384)
                ),
                false,
            ),
        ] {
            let payload = format!(r#"{{"jsonrpc":"2.0","id":"2","result":{{"key":null,"command_state":null,"outcome":"rejected","recovery":"not_needed","readiness":"unavailable","publication":"detached","report":{{"availability":"available","data":{{"output":null,"diagnostics":[],"metrics":{metrics}}}}}}}}}"#).into_bytes();
            let payload_bytes = payload.len();
            let wire = encode_frame(
                &Frame {
                    kind: FrameKind::Json,
                    request_id: 2,
                    payload,
                },
                &limits,
            )
            .unwrap();
            let ((), measured) = sc_alloc_probe::measure_peak(|| {
                let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
                decoder.expect(RequestId(2), &request).unwrap();
                match decoder.feed(&wire) {
                    Ok(responses) => {
                        assert!(valid, "{label}");
                        assert!(matches!(
                            &responses[0].1,
                            Ok(sc_view::client::ViewReply::Command(_))
                        ));
                        drop(responses);
                    }
                    Err(error) => {
                        assert!(!valid, "{label}: {error:?}");
                        assert_eq!(error.kind, ErrorKind::InvalidParams);
                        assert_eq!(error.message, "invalid command metrics");
                        drop(error);
                    }
                }
                drop(decoder);
            });
            assert!(measured.valid, "{label}: {measured:?}");
            assert_eq!(measured.live_bytes, 0, "{label}");
            // Existing raw reservation: payload plus owner, and 5P+4096 scratch.
            assert!(
                measured.peak_bytes < payload_bytes * 6 + 4096,
                "{label}: {measured:?}"
            );
            if label == "rows" {
                assert!(
                    measured.peak_bytes < payload_bytes + 16_384,
                    "row tree: {measured:?}"
                );
            }
            eprintln!("raw metrics {label} payload={payload_bytes} measured={measured:?}");
        }

        let mut sizes = std::collections::BTreeSet::new();
        for bits in [10, 14, 18] {
            for divisor in [2, 6] {
                let boundary = (1_usize << bits) / divisor;
                sizes.extend([boundary - 1, boundary, boundary + 1]);
            }
        }
        for count in sizes {
            let unicode = "\u{85}".repeat(count);
            for prefix in [0, (1 << 15) + 1] {
                let step = r"\u0061".repeat(prefix);
                for copied in [false, true] {
                    let bad = format!("\"{}{unicode}\"", if copied { r"\n" } else { "" });
                    for field in ["seq", "iter", "value"] {
                        let seq = if field == "seq" { bad.as_str() } else { "0" };
                        let iter = if field == "iter" {
                            bad.as_str()
                        } else {
                            "null"
                        };
                        let value = if field == "value" { bad.as_str() } else { "0" };
                        let metrics = format!(
                            r#"[{{"step":"{step}","seq":{seq},"iter":{iter},"name":"m","value":{value}}}]"#
                        );
                        let label = format!("{field} n={count} prefix={prefix} copied={copied}");
                        measure_metric_refusal(&limits, &request, &metrics, &label);
                    }
                }
                let metrics = format!(r#"[{{"step":"{step}","{unicode}":0}}]"#);
                let label = format!("unknown-field n={count} prefix={prefix}");
                measure_metric_refusal(&limits, &request, &metrics, &label);
            }
        }
        let unicode = "\u{85}".repeat(131_073);
        let step = r"\u0061".repeat((1 << 15) + 1);
        measure_metric_refusal(
            &limits,
            &request,
            &format!("\"{unicode}\""),
            "array-string n=131073",
        );
        let metrics = format!(
            r#"[{{"step":"{step}","seq":0,"iter":null,"name":"m","value":0}},"{unicode}"]"#
        );
        measure_metric_refusal(
            &limits,
            &request,
            &metrics,
            "row-string n=131073 prefix=32769",
        );

        let records=(1..=1024).map(|sequence| {
            if sequence%2==1 {serde_json::json!({"sequence":sequence,"attempt":null,"step":"","step_truncated":false,"view":null,"body":{"kind":"gap","first":sequence,"last":sequence}})}
            else {serde_json::json!({"sequence":sequence,"attempt":1,"step":"db.stats.s1","step_truncated":false,"view":key,"body":{"kind":"progress","done":sequence,"total":1024}})}
        }).collect::<Vec<_>>();
        let payload=serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":{
            "session":key.session,"after":0,"through":1024,"first_sequence":2,"last_sequence":1024,"dropped_before":1,"stream_state":"live",
            "current":{"attempt":1,"step":"db.stats.s1","step_truncated":false,"state":"running","progress":{"done":3,"total":10},"key":null,"readiness":"unavailable","publication":"detached"},
            "records":records,"more":false}})).unwrap();
        let payload_bytes = payload.len();
        let wire = encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 2,
                payload,
            },
            &limits,
        )
        .unwrap();
        let request = Request::ObservationsQuery(sc_view::observation::ObservationsQuery {
            session: key.session,
            after: 0,
            limit: 1024,
        });
        let ((), measured) = sc_alloc_probe::measure_peak(|| {
            let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
            decoder.expect(RequestId(2), &request).unwrap();
            let response = decoder.feed(&wire).unwrap();
            assert!(matches!(
                &response[0].1,
                Ok(sc_view::client::ViewReply::Observations(_))
            ));
            drop(response);
            drop(decoder);
        });
        assert!(measured.valid, "{measured:?}");
        assert_eq!(measured.live_bytes, 0);
        assert!(
            measured.peak_bytes < payload_bytes + 16_384,
            "observation validation allocated a record tree: {measured:?}"
        );
        eprintln!("raw observations records=1024 payload={payload_bytes} measured={measured:?}");

        for invalid in [false, true] {
            let mut page =
                serde_json::from_slice::<serde_json::Value>(&wire[sc_view::frame::HEADER_BYTES..])
                    .unwrap();
            page["result"]["records"][1]["body"] = serde_json::json!({"kind":"accepted_diagnostic","diagnostic":{
                "id":{"attempt":1,"origin":"env","task":null,"seq":0},"code":if invalid {"bad0005"} else {"API0005"},
                "declared_severity":"warning","summary":"quoted\"\\\n".repeat(384),"summary_truncated":false},
                "disposition":"reported","final_severity":"warning"});
            page["result"]["records"][1]["view"] = serde_json::Value::Null;
            let payload = serde_json::to_vec(&page).unwrap();
            let payload_bytes = payload.len();
            let encoded = encode_frame(
                &Frame {
                    kind: FrameKind::Json,
                    request_id: 2,
                    payload,
                },
                &limits,
            )
            .unwrap();
            let ((), measured) = sc_alloc_probe::measure_peak(|| {
                let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
                decoder.expect(RequestId(2), &request).unwrap();
                let response = decoder.feed(&encoded);
                if invalid {
                    let error = response.unwrap_err();
                    assert_eq!(error.kind, ErrorKind::InvalidParams);
                    assert_eq!(error.message, "invalid observation records");
                    drop(error);
                } else {
                    drop(response.unwrap());
                }
                drop(decoder);
            });
            assert!(measured.valid, "{measured:?}");
            assert_eq!(measured.live_bytes, 0);
            assert!(
                measured.peak_bytes < payload_bytes + 32_768,
                "escaped diagnostic or error path materialized records: {measured:?}"
            );
            eprintln!(
                "raw observations escaped/error invalid={invalid} payload={payload_bytes} measured={measured:?}"
            );
        }
    }
}
