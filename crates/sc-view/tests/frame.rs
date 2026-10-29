use sc_view::{
    error::ErrorKind,
    frame::{Frame, FrameDecoder, FrameKind, encode_frame},
    limits::Limits,
};

#[test]
fn golden_frame_survives_every_split() {
    let bytes = b"SCVW\x01\0\0\0\x01\0\0\0\x0a\0\0\0\x07\0\0\0\0\0\0\0{\"id\":\"7\"}";
    let frame = Frame {
        kind: FrameKind::Json,
        request_id: 7,
        payload: br#"{"id":"7"}"#.to_vec(),
    };
    assert_eq!(encode_frame(&frame, &Limits::default()).unwrap(), bytes);
    for split in 0..=bytes.len() {
        let mut decoder = FrameDecoder::new(&Limits::default());
        let mut frames = decoder.feed(&bytes[..split]).unwrap();
        frames.extend(decoder.feed(&bytes[split..]).unwrap());
        decoder.finish().unwrap();
        assert_eq!(frames, vec![frame.clone()], "split {split}");
    }
}

#[test]
fn header_length_and_reserved_fields_are_rejected_before_payload() {
    let mut bytes = *b"SCVW\x01\0\0\0\x01\0\0\0\xff\xff\xff\xff\x01\0\0\0\0\0\0\0";
    let mut decoder = FrameDecoder::new(&Limits::default());
    let error = decoder.feed(&bytes).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("payload"));
    assert_eq!(decoder.buffered_bytes(), 0);
    bytes[12..16].copy_from_slice(&0_u32.to_le_bytes());
    bytes[10] = 1;
    let error = FrameDecoder::new(&Limits::default())
        .feed(&bytes)
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
    assert!(error.message.contains("reserved"));
}

#[test]
fn mismatched_json_id_and_truncated_eof_are_errors() {
    let frame = Frame {
        kind: FrameKind::Json,
        request_id: 8,
        payload: br#"{"id":"7"}"#.to_vec(),
    };
    let error = encode_frame(&frame, &Limits::default()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
    assert!(error.message.contains("id"));
    let mut decoder = FrameDecoder::new(&Limits::default());
    decoder.feed(b"SCV").unwrap();
    let error = decoder.finish().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Parse);
    assert!(error.message.contains("truncated"));
}

#[test]
fn partial_feed_bounds_large_batches_and_preserves_progress() {
    let limits = Limits {
        frame_bytes: 64,
        json_bytes: 64,
        ..Limits::default()
    };
    let frame = Frame {
        kind: FrameKind::Tile,
        request_id: 0,
        payload: vec![],
    };
    let bytes = encode_frame(&frame, &Limits::default())
        .unwrap()
        .repeat(1000);
    let mut decoder = FrameDecoder::new(&limits);
    let error = decoder.feed(&bytes).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("batch"));
    let mut remaining = bytes.as_slice();
    let mut count = 0;
    while !remaining.is_empty() {
        let (used, result) = decoder.feed_partial(remaining).unwrap();
        assert!(used > 0);
        assert_eq!(result, Some(frame.clone()));
        remaining = &remaining[used..];
        count += 1;
    }
    assert_eq!(count, 1000);
    assert_eq!(decoder.buffered_bytes(), 0);
}

proptest::proptest! {
    #[test]
    fn malformed_streams_stay_bounded(bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..4096)) {
        let limits = Limits::default();
        let mut decoder = FrameDecoder::new(&limits);
        let _ = decoder.feed(&bytes);
        proptest::prop_assert!(decoder.buffered_bytes() <= usize::try_from(limits.frame_bytes).unwrap() + 24);
        let _ = decoder.finish();
        let _ = sc_view::tile::decode_tile(&bytes, &limits);
    }
}

#[test]
fn encoder_respects_resolved_frame_and_json_limits() {
    let frame = Frame {
        kind: FrameKind::Json,
        request_id: 7,
        payload: br#"{"id":"7"}"#.to_vec(),
    };
    let limits = Limits {
        frame_bytes: 9,
        json_bytes: 9,
        ..Limits::default()
    };
    let error = encode_frame(&frame, &limits).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("payload"));
    let limits = Limits {
        frame_bytes: 100,
        json_bytes: 9,
        ..Limits::default()
    };
    let error = encode_frame(&frame, &limits).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("JSON"));
    let limits = Limits {
        frame_bytes: 2_000_000,
        json_bytes: 2_000_000,
        ..Limits::default()
    };
    let frame = Frame {
        kind: FrameKind::Json,
        request_id: 0,
        payload: format!("{{\"text\":\"{}\"}}", "x".repeat(1_048_576)).into_bytes(),
    };
    assert!(encode_frame(&frame, &limits).is_ok());
}

#[test]
fn frame_quota_allows_partial_next_frame_at_every_split() {
    let limits = Limits::default();
    let frame = Frame {
        kind: FrameKind::Tile,
        request_id: 0,
        payload: vec![1, 2, 3],
    };
    let bytes = encode_frame(&frame, &limits).unwrap();
    for split in 1..bytes.len() {
        let mut batch = bytes.repeat(8);
        batch.extend_from_slice(&bytes[..split]);
        let mut decoder = FrameDecoder::new(&limits);
        let frames = decoder.feed(&batch).unwrap();
        assert_eq!(frames, vec![frame.clone(); 8], "split {split}");
        assert_eq!(
            decoder.feed(&bytes[split..]).unwrap(),
            vec![frame.clone()],
            "split {split}"
        );
        decoder.finish().unwrap();
    }
}
