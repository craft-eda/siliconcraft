use craft_core::geom::Point;
use sc_tiles::{Archive, BuildOptions, build};

use crate::build::{Placed, design, grid_instances};

fn archive_bytes(d: &craft_db::Design, threads: usize) -> Vec<u8> {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap();
    let mut out = Vec::new();
    pool.install(|| build(d, &mut out, &BuildOptions::default()).unwrap());
    out
}

#[test]
fn content_id_changes_when_any_tile_changes() {
    let base = grid_instances(10);
    let id = |placed: &[Placed], threads| {
        let bytes = archive_bytes(&design(Some(100_000), placed, 0), threads);
        let a = Archive::from_bytes(bytes.clone()).unwrap();
        (a.meta().content_id, bytes)
    };
    let (one, bytes_one) = id(&base, 1);
    let (four, bytes_four) = id(&base, 4);
    assert_eq!(one, four, "the id does not depend on the thread count");
    assert_eq!(bytes_one, bytes_four);
    // The same input again gives the same id.
    assert_eq!(id(&base, 2).0, one);
    // One instance moved by one DBU changes the id.
    let mut moved: Vec<Placed> = base
        .iter()
        .map(|p| Placed {
            at: p.at,
            orient: p.orient,
        })
        .collect();
    moved[37].at = Point {
        x: moved[37].at.x + 1,
        y: moved[37].at.y,
    };
    assert_ne!(id(&moved, 1).0, one);
    // The id is a hash of the content, not of a source file: no checkpoint hash is involved.
    assert_ne!(one, [0u8; 32]);
}
