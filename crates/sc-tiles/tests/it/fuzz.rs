use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};
use sc_tiles::{
    Feature, Kind, Layer, Limits, RASTER_LEN, Tile, TileId, decode, decode_raw, encode, encode_raw,
};

fn valid_tile() -> Tile {
    let mut raster = Box::new([0u8; RASTER_LEN]);
    for (i, b) in raster.iter_mut().enumerate() {
        *b = (i * 7 % 256) as u8;
    }
    let f = |layer, object, rect| Feature {
        layer,
        object,
        rect,
    };
    Tile {
        id: TileId { z: 5, x: 17, y: 3 },
        vectors: vec![
            (
                Layer::INSTANCES,
                (0..40u64)
                    .map(|i| {
                        f(
                            Layer::INSTANCES,
                            i * 3,
                            [i as i32 * 10, 5, i as i32 * 10 + 8, 40],
                        )
                    })
                    .collect(),
            ),
            (
                Layer::on(Kind::Pins, 0),
                vec![f(Layer::on(Kind::Pins, 0), 9, [-3, -4, 2, 2])],
            ),
        ],
        rasters: vec![(Layer::ROWS, sc_tiles::Raster::from_coverage(&raster))],
        labels: vec![(1, "a/b".into()), (4, "c".into())],
    }
}

fn config() -> Config {
    Config {
        cases: 2048,
        rng_seed: RngSeed::Fixed(0x7117_e5ed),
        failure_persistence: None,
        ..Config::default()
    }
}

/// Whatever the bytes are, the decoders return a value or an error; they do not panic, and a
/// small limit keeps them from decoding more than it allows.
#[test]
fn decode_fuzz_corpus_never_panics() {
    let tight = Limits {
        max_decompressed: 1 << 16,
        max_features: 1 << 10,
        max_layers: 1 << 10,
    };
    let valid = encode(&valid_tile());
    let raw = encode_raw(&valid_tile());
    let mut runner = TestRunner::new(config());
    // 1. arbitrary bytes
    runner
        .run(&proptest::collection::vec(any::<u8>(), 0..512), |bytes| {
            let _ = decode(&bytes, &Limits::default());
            let _ = decode(&bytes, &tight);
            let _ = decode_raw(&bytes, &tight);
            Ok(())
        })
        .unwrap();
    // 2. flipped, truncated and extended valid frames
    let mut runner = TestRunner::new(config());
    runner
        .run(
            &(
                0..valid.len(),
                any::<u8>(),
                0..valid.len(),
                proptest::collection::vec(any::<u8>(), 0..8),
            ),
            |(at, xor, cut, tail)| {
                let mut b = valid.clone();
                b[at] ^= xor;
                let _ = decode(&b, &Limits::default());
                let _ = decode(&valid[..cut], &Limits::default());
                let mut e = valid.clone();
                e.extend_from_slice(&tail);
                let _ = decode(&e, &Limits::default());
                Ok(())
            },
        )
        .unwrap();
    // 3. flipped, truncated and spliced raw payloads (this is where a count or a varint lies)
    let mut runner = TestRunner::new(config());
    runner
        .run(
            &(
                0..raw.len(),
                any::<u8>(),
                0..raw.len(),
                proptest::collection::vec(any::<u8>(), 0..16),
            ),
            |(at, xor, cut, splice)| {
                let mut b = raw.clone();
                b[at] ^= xor;
                let _ = decode_raw(&b, &tight);
                let _ = decode_raw(&raw[..cut], &tight);
                let mut s = raw[..cut].to_vec();
                s.extend_from_slice(&splice);
                s.extend_from_slice(&raw[cut..]);
                let _ = decode_raw(&s, &tight);
                Ok(())
            },
        )
        .unwrap();
    // The unmodified tile still decodes.
    assert!(decode(&valid, &Limits::default()).is_ok());
}
