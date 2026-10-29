use sc_alloc_probe::Counting;
use sc_view::{error::ErrorKind, frame::FrameDecoder, limits::Limits, tile::decode_tile};

#[global_allocator]
static ALLOC: Counting = Counting::new();

// One test in this binary: allocation counters are global to the process.
#[test]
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
}
