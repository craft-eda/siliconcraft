//! The clock tree layer of a tile: the round trip, and a decoder that refuses what it is given.

use sc_tiles::TileId;
use sc_tiles::ctree::{CtreeTile, Point, Segment, decode, decode_raw, encode, encode_raw};
use sc_tiles::{DecodeError, Limits};

fn sample() -> CtreeTile {
    CtreeTile {
        id: Some(TileId { z: 3, x: 5, y: 2 }),
        segments: vec![
            Segment {
                tree: 0,
                node: 1,
                at: [100, 200, 4000, 200],
                arrival: [10.0, 11.5, 20.25, f32::NAN],
            },
            Segment {
                tree: 0,
                node: 7,
                at: [4000, -50, 4000, 9000],
                arrival: [12.0, 13.0, 21.0, 22.0],
            },
        ],
        points: vec![Point {
            tree: 1,
            node: 40,
            at: [-300, 77],
            arrival: [1.0, 2.0, 3.0, 4.0],
        }],
    }
}

fn same(a: &CtreeTile, b: &CtreeTile) -> bool {
    let bits = |x: &[f32; 4]| x.map(f32::to_bits);
    a.id == b.id
        && a.segments.len() == b.segments.len()
        && a.points.len() == b.points.len()
        && a.segments.iter().zip(&b.segments).all(|(p, q)| {
            (p.tree, p.node, p.at, bits(&p.arrival)) == (q.tree, q.node, q.at, bits(&q.arrival))
        })
        && a.points.iter().zip(&b.points).all(|(p, q)| {
            (p.tree, p.node, p.at, bits(&p.arrival)) == (q.tree, q.node, q.at, bits(&q.arrival))
        })
}

#[test]
fn a_tile_reads_back_as_written_and_encodes_the_same_bytes() {
    let t = sample();
    let bytes = encode(&t);
    let back = decode(&bytes, &Limits::default()).unwrap();
    assert!(same(&t, &back), "{back:?}");
    assert_eq!(encode(&back), bytes);
    let empty = CtreeTile {
        id: Some(TileId { z: 0, x: 0, y: 0 }),
        ..CtreeTile::default()
    };
    assert!(same(
        &empty,
        &decode(&encode(&empty), &Limits::default()).unwrap()
    ));
}

#[test]
fn a_damaged_tile_is_an_error_and_never_a_panic_or_an_allocation_by_its_counts() {
    let raw = encode_raw(&sample());
    // Every cut of the payload is an error, none a panic.
    for n in 0..raw.len() {
        assert!(
            decode_raw(&raw[..n], &Limits::default()).is_err(),
            "cut at {n}"
        );
    }
    // Trailing bytes.
    let mut more = raw.clone();
    more.push(0);
    assert_eq!(
        decode_raw(&more, &Limits::default()).unwrap_err(),
        DecodeError::Trailing
    );
    // A count of segments far beyond the bytes left: refused before anything is sized by it.
    let mut bomb = vec![1u8, 0, 0, 0, 0, 0];
    bomb.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0x0f]);
    assert!(matches!(
        decode_raw(&bomb, &Limits::default()),
        Err(DecodeError::Count { .. })
    ));
    // Another version.
    let mut other = raw.clone();
    other[0] = 9;
    assert_eq!(
        decode_raw(&other, &Limits::default()).unwrap_err(),
        DecodeError::Invalid("version")
    );
    // The limit on features applies.
    let small = Limits {
        max_features: 1,
        ..Limits::default()
    };
    assert!(matches!(
        decode_raw(&raw, &small),
        Err(DecodeError::Count { .. })
    ));
}
