//! A raster sample is the fraction of its area that the features cover, times 255; a coarser level
//! is the mean of the four samples below it; the archive stores 4-bit levels.

use craft_core::geom::{Orient, Point};
use sc_tiles::{Archive, BuildOptions, Layer, RASTER, TileId, build};

use crate::build::{Placed, design};

/// The size of the instance of the test library.
const W: i64 = 100;
const H: i64 = 200;

fn make(placed: &[Placed]) -> Archive {
    let d = design(Some(100_000), placed, 0);
    let mut out = Vec::new();
    build(&d, &mut out, &BuildOptions::default()).unwrap();
    Archive::from_bytes(out).unwrap()
}

/// The coverage of one sample by `rects`, `round(fraction * 255)`, at least 1 where covered, from
/// exact integer areas.
fn exact8(rects: &[[i64; 4]], s: i64, i: usize, j: usize) -> u32 {
    let (x0, y0) = (i as i64 * s, j as i64 * s);
    let mut covered = 0i64;
    for r in rects {
        let w = (r[2].min(x0 + s) - r[0].max(x0)).max(0);
        let h = (r[3].min(y0 + s) - r[1].max(y0)).max(0);
        covered += w * h;
    }
    if covered == 0 {
        return 0;
    }
    let area = s * s;
    (((covered * 255 * 2 + area) / (2 * area)) as u32).clamp(1, 255)
}

fn quant4(v: u32) -> u32 {
    if v == 0 {
        0
    } else {
        ((v * 15 + 127) / 255).max(1)
    }
}

fn raster_of(a: &Archive, id: TileId) -> Vec<u8> {
    let t = crate::build::merged(a, id).unwrap();
    let (_, r) = t
        .rasters
        .into_iter()
        .find(|(l, _)| *l == Layer::INSTANCES)
        .expect("an instance raster");
    r.to_coverage().to_vec()
}

#[test]
fn raster_samples_are_covered_area_and_coarser_levels_are_their_mean() {
    // A first build tells the levels: the highest level where instances are a raster.
    let probe = make(&[Placed {
        at: Point { x: 1000, y: 1000 },
        orient: Orient::N,
    }]);
    let world = probe.meta().world;
    let raster_top = crate::build::tile_ids(&probe)
        .into_iter()
        .filter(|id| {
            crate::build::merged(&probe, *id)
                .unwrap()
                .rasters
                .iter()
                .any(|(l, _)| *l == Layer::INSTANCES)
        })
        .map(|id| id.z)
        .max()
        .expect("a raster level");
    let kz = raster_top + 1; // the vector level below it
    let s = world.tile_side(kz) / RASTER as i64; // DBU per sample at the vector level
    assert!(s >= 4 && s % 4 == 0, "sample {s}");
    // One instance covers exactly half of a sample in x and a full sample column next to it, one
    // is aligned to the grid, one sits at an odd offset.
    let at = [
        (10 * s + s / 2, 10 * s),
        (20 * s, 20 * s),
        (30 * s + 3, 30 * s + 5),
        (40 * s + s / 4, 40 * s + 3 * s / 4),
    ];
    let placed: Vec<Placed> = at
        .iter()
        .map(|(x, y)| Placed {
            at: Point {
                x: *x as i32,
                y: *y as i32,
            },
            orient: Orient::N,
        })
        .collect();
    let rects: Vec<[i64; 4]> = at.iter().map(|(x, y)| [*x, *y, *x + W, *y + H]).collect();
    let a = make(&placed);
    assert_eq!(a.meta().world, world);

    // Exact 8-bit samples at the vector level, tile (0, 0); then the builder's means.
    let mut level: Vec<u32> = (0..RASTER * RASTER)
        .map(|n| exact8(&rects, s, n % RASTER, n / RASTER))
        .collect();
    let mut checked_partial = 0;
    for z in (0..=raster_top).rev() {
        // The mean of 2 x 2, rounded to nearest, in the lower-left quarter of the tile above.
        let half = RASTER / 2;
        let mut next = vec![0u32; RASTER * RASTER];
        for j in 0..half {
            for i in 0..half {
                let sum: u32 = [(0, 0), (1, 0), (0, 1), (1, 1)]
                    .iter()
                    .map(|(dx, dy)| level[(2 * j + dy) * RASTER + 2 * i + dx])
                    .sum();
                next[j * RASTER + i] = (sum + 2) / 4;
            }
        }
        level = next;
        if z > raster_top {
            continue;
        }
        let got = raster_of(&a, TileId { z, x: 0, y: 0 });
        for (n, (g, want)) in got.iter().zip(&level).enumerate() {
            let want4 = quant4(*want) * 17;
            assert_eq!(
                u32::from(*g),
                want4,
                "level {z} sample ({}, {}): exact {want}",
                n % RASTER,
                n / RASTER
            );
            if *want > 0 && *want < 255 {
                checked_partial += 1;
            }
        }
        // Total coverage is preserved by the mean, up to rounding (4-bit steps of the samples).
        let total: u64 = got.iter().map(|b| u64::from(*b)).sum();
        assert!(total > 0);
    }
    assert!(checked_partial > 40, "{checked_partial}");
    // A sample that is exactly half covered is 128 of 255 and reads back as 4-bit level 8 (136).
    assert_eq!(exact8(&[[0, 0, 2, 4]], 4, 0, 0), 128);
    assert_eq!(quant4(128) * 17, 136);
}

#[test]
fn raster_has_one_sample_per_tile_pixel() {
    let probe = make(&[Placed {
        at: Point { x: 1000, y: 1000 },
        orient: Orient::N,
    }]);
    let world = probe.meta().world;
    // The root is a raster for instances; one tile pixel is `side / TILE_PX` DBU there.
    let root = TileId { z: 0, x: 0, y: 0 };
    assert!(
        crate::build::merged(&probe, root)
            .unwrap()
            .rasters
            .iter()
            .any(|(l, _)| *l == Layer::INSTANCES),
        "the root level is a raster"
    );
    let p = world.tile_side(0) / sc_tiles::TILE_PX;
    assert!(p > H, "a pixel ({p} DBU) is larger than an instance");
    let (col, row) = (37usize, 91usize);
    // The instance lies inside one pixel (one DBU in from its corner).
    let a = make(&[Placed {
        at: Point {
            x: (col as i64 * p + 1) as i32,
            y: (row as i64 * p + 1) as i32,
        },
        orient: Orient::N,
    }]);
    assert_eq!(a.meta().world, world);
    let r = raster_of(&a, root);
    assert_eq!(r.len(), (sc_tiles::TILE_PX * sc_tiles::TILE_PX) as usize);
    assert_eq!(RASTER as i64, sc_tiles::TILE_PX);
    let set: Vec<usize> = (0..r.len()).filter(|n| r[*n] != 0).collect();
    assert_eq!(
        set,
        vec![row * RASTER + col],
        "exactly one sample, at its pixel"
    );
}

#[test]
fn the_meta_carries_the_typical_size_of_a_layer() {
    // Three instances of 100 x 200 DBU: the typical size is that, to within a step of the
    // histogram (an eighth).
    let at = |x: i32| Placed {
        at: Point { x, y: 1000 },
        orient: Orient::N,
    };
    let a = make(&[at(1000), at(3000), at(5000)]);
    let m = a.meta();
    let i = m
        .layers
        .iter()
        .position(|l| *l == Layer::INSTANCES)
        .unwrap();
    let [w, h] = m.layer_sizes[i];
    assert!(w.abs_diff(W as u32) <= W as u32 / 8, "{w}");
    assert!(h.abs_diff(H as u32) <= H as u32 / 8, "{h}");
    assert_eq!(m.layer_sizes.len(), m.layers.len());
    let client = sc_tiles::route::ClientMeta::of(m);
    assert_eq!(
        client.size_of(Layer::NONE, sc_tiles::Kind::Instances),
        Some([w, h])
    );
}
