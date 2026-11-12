//! The rule check layer of a tile: the round trip, and a decoder that refuses what it is given.

use sc_tiles::TileId;
use sc_tiles::drc::{Bin, DrcTile, Marker, decode, decode_raw, encode, encode_raw};
use sc_tiles::{DecodeError, Limits};

fn sample() -> DrcTile {
    DrcTile {
        id: Some(TileId { z: 4, x: 9, y: 1 }),
        markers: vec![
            Marker {
                id: 3,
                rule: 3,
                layer: 2,
                rect: [1000, -40, 1020, 600],
            },
            Marker {
                id: 17,
                rule: 0,
                layer: 4,
                rect: [-500, 200, -500, 200],
            },
        ],
        bin: 40_000,
        bins: vec![
            Bin {
                at: [-2, 7],
                counts: vec![(0, 3), (3, 22)],
            },
            Bin {
                at: [5, 0],
                counts: vec![(18, 1)],
            },
        ],
    }
}

#[test]
fn a_tile_reads_back_as_written_and_encodes_the_same_bytes() {
    let t = sample();
    let bytes = encode(&t);
    let back = decode(&bytes, &Limits::default()).unwrap();
    assert_eq!(back, t);
    assert_eq!(encode(&back), bytes);
    assert_eq!(back.bins[0].total(), 25);
    let empty = DrcTile {
        id: Some(TileId { z: 0, x: 0, y: 0 }),
        ..DrcTile::default()
    };
    assert_eq!(decode(&encode(&empty), &Limits::default()).unwrap(), empty);
}

#[test]
fn a_damaged_tile_is_an_error_and_never_a_panic_or_an_allocation_by_its_counts() {
    let raw = encode_raw(&sample());
    for n in 0..raw.len() {
        assert!(
            decode_raw(&raw[..n], &Limits::default()).is_err(),
            "cut at {n}"
        );
    }
    let mut more = raw.clone();
    more.push(0);
    assert_eq!(
        decode_raw(&more, &Limits::default()).unwrap_err(),
        DecodeError::Trailing
    );
    // A count of markers far beyond the bytes left: refused before anything is sized by it.
    let mut bomb = vec![1u8, 0, 0, 0, 0, 0];
    bomb.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0x0f]);
    assert!(matches!(
        decode_raw(&bomb, &Limits::default()),
        Err(DecodeError::Count { .. })
    ));
    let mut other = raw.clone();
    other[0] = 9;
    assert_eq!(
        decode_raw(&other, &Limits::default()).unwrap_err(),
        DecodeError::Invalid("version")
    );
    let small = Limits {
        max_features: 1,
        ..Limits::default()
    };
    assert!(matches!(
        decode_raw(&raw, &small),
        Err(DecodeError::Count { .. })
    ));
}
