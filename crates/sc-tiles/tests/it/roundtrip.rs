use sc_tiles::{
    DecodeError, Feature, Kind, Layer, Limits, RASTER_LEN, Tile, TileId, decode, decode_raw, encode,
};

fn feat(layer: Layer, object: u64, rect: [i32; 4]) -> Feature {
    Feature {
        layer,
        object,
        rect,
    }
}

fn sample() -> Tile {
    let mut raster = Box::new([0u8; RASTER_LEN]);
    for (i, b) in raster.iter_mut().enumerate() {
        *b = (i % 16) as u8 * 17;
    }
    Tile {
        id: TileId { z: 7, x: 100, y: 3 },
        vectors: vec![
            (
                Layer::INSTANCES,
                vec![
                    feat(
                        Layer::INSTANCES,
                        1,
                        [i32::MIN, i32::MIN, i32::MAX, i32::MAX],
                    ),
                    feat(Layer::INSTANCES, (1 << 60) + 5, [-5, -7, 3, 9]),
                    feat(Layer::INSTANCES, u64::MAX, [10, 10, 10, 10]),
                ],
            ),
            (
                Layer::on(Kind::Pins, 0),
                vec![feat(
                    Layer::on(Kind::Pins, 0),
                    (1u64 << 53) + 1,
                    [0, 0, 1, 1],
                )],
            ),
            (Layer::ROWS, vec![]),
        ],
        rasters: vec![(
            Layer::on(Kind::IoPins, 3),
            sc_tiles::Raster::from_coverage(&raster),
        )],
        labels: vec![(3, "top/u_a".to_owned()), (2, String::new())],
    }
}

#[test]
fn roundtrip_exact_dbu_and_ids() {
    let t = sample();
    let bytes = encode(&t);
    assert_eq!(decode(&bytes, &Limits::default()).unwrap(), t);
    // every layer tag survives
    let all = Tile {
        id: TileId { z: 0, x: 0, y: 0 },
        // Every kind except labels, on a technology layer where the kind has one; the extremes of
        // the index (0, 1000 and the last one before "none") must survive.
        vectors: Kind::ALL
            .iter()
            .filter(|k| **k != Kind::Labels)
            .flat_map(|&k| {
                if k.has_tech() {
                    [
                        Layer::on(k, 0),
                        Layer::on(k, 1000),
                        Layer::on(k, Layer::NONE - 1),
                    ]
                    .to_vec()
                } else {
                    vec![Layer::placement(k)]
                }
            })
            .map(|l| {
                (
                    l,
                    vec![feat(l, u64::MAX - 1, [i32::MAX - 1, 0, i32::MAX, 1])],
                )
            })
            .collect(),
        rasters: vec![],
        labels: vec![],
    };
    assert_eq!(decode(&encode(&all), &Limits::default()).unwrap(), all);
}

#[test]
fn decode_rejects_truncated_and_trailing() {
    let bytes = encode(&sample());
    for n in 0..bytes.len() {
        assert!(
            decode(&bytes[..n], &Limits::default()).is_err(),
            "prefix of {n} bytes decoded"
        );
    }
    let mut more = bytes.clone();
    more.push(0);
    assert!(decode(&more, &Limits::default()).is_err());
}

#[test]
fn decode_rejects_huge_count() {
    // raw payload: version 1, z=0 x=0 y=0, origin 0 0, one vector block of layer kind 3 with
    // count 2^40
    let mut raw = vec![1u8, 0, 0, 0, 0, 0, 1, 3];
    let mut v = 1u64 << 40;
    while v >= 0x80 {
        raw.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    raw.push(v as u8);
    let limits = Limits {
        max_decompressed: 1 << 20,
        max_features: 1 << 20,
        max_layers: 1 << 10,
    };
    let e = decode_raw(&raw, &limits).unwrap_err();
    assert!(matches!(e, DecodeError::Count { .. }), "{e:?}");
}

#[test]
fn decode_rejects_oversize_output() {
    let t = sample();
    let limits = Limits {
        max_decompressed: 1000,
        max_features: 100,
        max_layers: 1 << 10,
    };
    let e = decode(&encode(&t), &limits).unwrap_err();
    assert!(matches!(e, DecodeError::TooLarge), "{e:?}");
}

#[test]
fn decode_never_panics_on_flipped_bytes() {
    let bytes = encode(&sample());
    for i in 0..bytes.len() {
        let mut b = bytes.clone();
        b[i] ^= 0x55;
        let _ = decode(&b, &Limits::default());
    }
}

#[test]
fn rasters_are_stored_as_four_bit_levels() {
    let mut raster = Box::new([0u8; RASTER_LEN]);
    // 0 stays 0, anything covered stays visible, 255 stays 255, others round to a multiple of 17.
    for (i, v) in [0u8, 1, 8, 9, 25, 26, 100, 128, 254, 255]
        .into_iter()
        .enumerate()
    {
        raster[i] = v;
    }
    let mut t = sample();
    t.rasters = vec![(Layer::ROWS, sc_tiles::Raster::from_coverage(&raster))];
    let back = decode(&encode(&t), &Limits::default()).unwrap();
    let got: Vec<u8> = back.rasters[0].1.to_coverage()[..10].to_vec();
    assert_eq!(got, [0, 17, 17, 17, 17, 34, 102, 136, 255, 255]);
    // Idempotent: the decoded tile encodes to the same bytes.
    assert_eq!(
        encode(&back),
        encode(&decode(&encode(&back), &Limits::default()).unwrap())
    );
    // The raster takes half the samples: a flat tile is far below RASTER_LEN raw.
    assert!(sc_tiles::encode_raw(&t).len() < RASTER_LEN / 2 + 600);
}

fn varint(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while v >= 0x80 {
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
    out
}

fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

/// The raw payload of a tile with one feature `[5, 5, 6, 6]`, with its two size varints replaced.
fn raw_with_sizes(w: i64, h: i64) -> Vec<u8> {
    let t = Tile {
        id: TileId { z: 1, x: 0, y: 0 },
        vectors: vec![(
            Layer::on(Kind::Pins, 0),
            vec![Feature {
                layer: Layer::on(Kind::Pins, 0),
                object: 1,
                rect: [5, 5, 6, 6],
            }],
        )],
        rasters: vec![],
        labels: vec![],
    };
    let mut raw = sc_tiles::encode_raw(&t);
    // The payload ends with width 1 and height 1 (zigzag 2 each), no rasters, no labels.
    assert_eq!(raw[raw.len() - 4..], [2, 2, 0, 0]);
    raw.truncate(raw.len() - 4);
    raw.extend(varint(zigzag(w)));
    raw.extend(varint(zigzag(h)));
    raw.extend([0, 0]);
    raw
}

#[test]
fn a_huge_or_negative_size_is_an_error_not_an_overflow() {
    let limits = Limits::default();
    assert!(decode_raw(&raw_with_sizes(1, 1), &limits).is_ok());
    // lo + size overflows i64.
    assert_eq!(
        decode_raw(&raw_with_sizes(i64::MAX, 1), &limits),
        Err(DecodeError::Invalid("coordinate"))
    );
    assert_eq!(
        decode_raw(&raw_with_sizes(1, i64::MAX), &limits),
        Err(DecodeError::Invalid("coordinate"))
    );
    // lo + size fits i64 but not an i32 coordinate.
    assert_eq!(
        decode_raw(&raw_with_sizes(i64::from(i32::MAX) + 1, 1), &limits),
        Err(DecodeError::Invalid("coordinate"))
    );
    // A negative size is not a rectangle.
    assert_eq!(
        decode_raw(&raw_with_sizes(-5, 1), &limits),
        Err(DecodeError::Invalid("size"))
    );
    assert_eq!(
        decode_raw(&raw_with_sizes(1, i64::MIN), &limits),
        Err(DecodeError::Invalid("size"))
    );
}

#[test]
fn a_frame_asking_for_a_big_window_is_refused() {
    // A valid empty frame whose header asks for a 2^25 byte window.
    let frame = [0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x78, 0x01, 0x00, 0x00];
    let tight = Limits {
        max_decompressed: 1 << 16,
        max_features: 1 << 10,
        max_layers: 1 << 10,
    };
    let err = decode(&frame, &tight).unwrap_err();
    assert!(matches!(err, DecodeError::Frame(_)), "{err:?}");
    // With room for the window the frame is read (and then fails as an empty payload).
    let roomy = Limits {
        max_decompressed: 1 << 26,
        max_features: 1 << 10,
        max_layers: 1 << 10,
    };
    assert_eq!(decode(&frame, &roomy), Err(DecodeError::Truncated));
}
