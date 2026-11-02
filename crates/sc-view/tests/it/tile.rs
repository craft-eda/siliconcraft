use sc_view::{error::ErrorKind, limits::Limits, tile::decode_tile};

fn header(count: u32, pool: u32) -> Vec<u8> {
    let mut bytes = vec![0; 64];
    bytes[56..60].copy_from_slice(&count.to_le_bytes());
    bytes[60..64].copy_from_slice(&pool.to_le_bytes());
    bytes
}

#[test]
fn empty_tile_rejects_trailing_bytes_and_huge_counts() {
    let mut bytes = header(0, 0);
    assert!(decode_tile(&bytes, &Limits::default()).is_ok());
    bytes.push(0);
    let error = decode_tile(&bytes, &Limits::default()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
    assert!(error.message.contains("length"));
    let error = decode_tile(&header(u32::MAX, u32::MAX), &Limits::default()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert!(error.message.contains("record"));
}

#[test]
fn record_rejects_reserved_bits_negative_zero_and_bad_utf8() {
    let mut bytes = header(1, 3);
    let mut record = [0_u8; 32];
    record[0] = 3;
    record[2] = 8;
    bytes.extend(record);
    bytes.extend([1, 0, 0xff]);
    let error = decode_tile(&bytes, &Limits::default()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
    assert!(error.message.contains("UTF-8"));
    bytes[98] = b'x';
    bytes[69] = 1;
    let error = decode_tile(&bytes, &Limits::default()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
    assert!(error.message.contains("reserved"));
    bytes[69] = 0;
    bytes[64] = 4;
    bytes[66] = 9;
    bytes[92..96].copy_from_slice(&0x8000_0000_u32.to_le_bytes());
    let error = decode_tile(&bytes, &Limits::default()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
    assert!(error.message.contains("density"));
}

#[test]
fn canonical_record_bytes_round_trip_and_reserved_mutations_fail() {
    use sc_view::{
        identity::{SessionId, ViewKey},
        request::LayerKind,
        tile::{RecordValue, Tile, TileRecord, encode_tile},
    };
    let key = ViewKey {
        session: SessionId([0; 16]),
        design: 0,
        generation: 0,
        epoch: 0,
        revision: 0,
    };
    let tile = Tile {
        key,
        tile_id: 0,
        lod: 0,
        label_pool: vec![1, 0, b'x'],
        records: vec![
            TileRecord {
                layer: LayerKind::Die,
                object: None,
                coordinates: [0; 4],
                value: RecordValue::Rectangle,
            },
            TileRecord {
                layer: LayerKind::LogicalConnections,
                object: None,
                coordinates: [0; 4],
                value: RecordValue::LogicalSegment,
            },
            TileRecord {
                layer: LayerKind::Labels,
                object: None,
                coordinates: [0; 4],
                value: RecordValue::Label(0),
            },
            TileRecord {
                layer: LayerKind::Density,
                object: None,
                coordinates: [0; 4],
                value: RecordValue::Density(1.0),
            },
        ],
    };
    let mut expected = header(4, 3);
    expected.extend([
        1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0,
    ]);
    expected.extend([
        2, 1, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0,
    ]);
    expected.extend([
        3, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0,
    ]);
    expected.extend([
        4, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        128, 63,
    ]);
    expected.extend([1, 0, b'x']);
    assert_eq!(encode_tile(&tile, &Limits::default()).unwrap(), expected);
    assert_eq!(decode_tile(&expected, &Limits::default()).unwrap(), tile);
    for offset in [
        53, 54, 55, 69, 70, 71, 101, 102, 103, 133, 134, 135, 165, 166, 167,
    ] {
        let mut changed = expected.clone();
        changed[offset] = 1;
        let error = decode_tile(&changed, &Limits::default()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidRequest);
        assert!(error.message.contains("reserved"));
    }
}
#[test]
fn checked_tile_encoding_cancels_during_records_and_canonical_validation() {
    use sc_view::{
        SessionId, ViewKey,
        error::ViewError,
        request::LayerKind,
        tile::{RecordValue, Tile, TileRecord, encode_tile, encode_tile_checked},
    };
    let tile = Tile {
        key: ViewKey {
            session: SessionId([0; 16]),
            design: 1,
            generation: 0,
            epoch: 0,
            revision: 0,
        },
        tile_id: 1,
        lod: 2,
        records: vec![
            TileRecord {
                layer: LayerKind::Instances,
                object: None,
                coordinates: [0, 0, 1, 1],
                value: RecordValue::Rectangle
            };
            16
        ],
        label_pool: vec![],
    };
    let expected = encode_tile(&tile, &Limits::default()).unwrap();
    assert_eq!(
        encode_tile_checked(&tile, &Limits::default(), || Ok(())).unwrap(),
        expected
    );
    for stop in [4, 20] {
        let mut checks = 0;
        let e = encode_tile_checked(&tile, &Limits::default(), || {
            checks += 1;
            if checks == stop {
                Err(ViewError::new(
                    ErrorKind::Cancelled,
                    "cancelled inside tile codec",
                ))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Cancelled);
        assert_eq!(e.message, "cancelled inside tile codec");
        assert_eq!(checks, stop);
    }
}
