use sc_tiles::route::{ClientMeta, route_tiles};
use sc_tiles::{Archive, BuildOptions, build};

use crate::build::{design, grid_instances};

/// Bytes of the unique tiles of the built-in route on the fixture below, with the spike
/// encoding (zstd level 3 of 8-bit coverage rasters, no change of representation).
const SPIKE_ROUTE_BYTES: usize = 60_158;

#[test]
fn coarse_route_bytes_below_baseline() {
    let d = design(Some(100_000), &grid_instances(40), 0);
    let mut out = Vec::new();
    build(&d, &mut out, &BuildOptions::default()).unwrap();
    let a = Archive::from_bytes(out).unwrap();
    let meta = ClientMeta::of(a.meta());
    let tiles = route_tiles(&meta, (2048, 1536));
    let bytes: usize = tiles
        .iter()
        .filter_map(|t| a.get(*t, sc_tiles::PLACEMENT))
        .map(<[u8]>::len)
        .sum();
    println!("route tiles {} bytes {bytes}", tiles.len());
    assert!(!tiles.is_empty());
    assert!(
        bytes < SPIKE_ROUTE_BYTES,
        "route bytes {bytes} are not below the spike encoding's {SPIKE_ROUTE_BYTES}"
    );
}
