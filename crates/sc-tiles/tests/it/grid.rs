use sc_tiles::{TileId, World, cover};

fn world(origin: [i32; 2], log2: u8, zmax: u8) -> World {
    World {
        origin,
        log2_side: log2,
        zmax,
    }
}

#[test]
fn cover_at_full_view_is_level_0_single_tile() {
    let w = world([0, 0], 20, 8);
    let side = w.side() as f64;
    let (z, tiles) = cover(&w, [0.0, 0.0, side, side], 512.0 / side);
    assert_eq!(z, 0);
    assert_eq!(tiles, vec![TileId { z: 0, x: 0, y: 0 }]);
}

#[test]
fn cover_selects_level_by_scale() {
    let w = world([0, 0], 20, 8);
    let side = w.side() as f64;
    let view = [0.0, 0.0, side, side];
    // 512 px per tile: level z has 512 * 2^z / side px per DBU.
    for z in 0..=8u8 {
        let scale = 512.0 * f64::from(1u32 << z) / side;
        let (got, tiles) = cover(&w, view, scale);
        assert_eq!(got, z);
        assert_eq!(tiles.len(), 1usize << (2 * z));
    }
    // beyond zmax is capped
    assert_eq!(cover(&w, view, 1e9).0, 8);
    // a scale between two levels takes the sharper one
    let s = 512.0 * 2.0 * 1.5 / side;
    assert_eq!(cover(&w, view, s).0, 2);
}

#[test]
fn cover_negative_origin_half_open_edges() {
    let w = world([-1024, -2048], 11, 4);
    // level 1: tiles of 1024 DBU. The view is exactly tile (0,0).
    let scale = 512.0 * 2.0 / 2048.0;
    let (z, tiles) = cover(&w, [-1024.0, -2048.0, 0.0, -1024.0], scale);
    assert_eq!(z, 1);
    assert_eq!(tiles, vec![TileId { z: 1, x: 0, y: 0 }]);
    // one DBU more takes the next column and row
    let (_, tiles) = cover(&w, [-1024.0, -2048.0, 1.0, -1023.0], scale);
    assert_eq!(
        tiles,
        vec![
            TileId { z: 1, x: 0, y: 0 },
            TileId { z: 1, x: 1, y: 0 },
            TileId { z: 1, x: 0, y: 1 },
            TileId { z: 1, x: 1, y: 1 },
        ]
    );
    // bounds agree with the grid
    assert_eq!(TileId { z: 1, x: 1, y: 1 }.bounds(&w), [0, -1024, 1024, 0]);
}
