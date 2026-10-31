use sc_alloc_probe::Counting;
use sc_view::{error::ErrorKind, frame::FrameDecoder, limits::Limits, tile::decode_tile};

#[global_allocator]
static ALLOC: Counting = Counting::new();

// One test in this binary: allocation counters are global to the process.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one allocation witness serializes measurements under the process global allocator"
)]
fn hostile_inputs_and_completed_batches_have_bounded_allocations() {
    let limits = Limits::default();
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
        let payload = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":{"key":null,"outcome":"rejected","recovery":"not_needed","readiness":"unavailable","publication":"detached","report":{"availability":"available","data":{"output":vec![true; 20_000],"diagnostics":[]}}}})).unwrap();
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
