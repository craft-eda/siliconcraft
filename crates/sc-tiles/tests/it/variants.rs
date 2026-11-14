//! Coarse-level encoding experiments on a real archive. Ignored by default; run with
//! `SC_TILES_ARCHIVE=<file.sctiles> SC_TILES_PNG_DIR=<dir> cargo nextest run -p sc-tiles
//! --run-ignored only variants -- --nocapture`. It re-encodes the tiles of the built-in route
//! with each raster variant and prints the bytes, and renders a few overview tiles to PNG.

use std::path::PathBuf;

use sc_tiles::route::{ClientMeta, route_tiles};
use sc_tiles::{Archive, Limits, RASTER, Tile, TileId, decode, encode_raw};

type Raster = Vec<u8>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Variant {
    Base,
    Q4Byte,
    Q4Pack,
    R128,
    R128Q4Pack,
}

const VARIANTS: [Variant; 5] = [
    Variant::Base,
    Variant::Q4Byte,
    Variant::Q4Pack,
    Variant::R128,
    Variant::R128Q4Pack,
];

fn quant4(v: u8) -> u8 {
    if v == 0 {
        return 0;
    }
    let q = ((u32::from(v) * 15 + 127) / 255) as u8;
    q.max(1)
}

fn halve(r: &[u8], n: usize) -> Raster {
    let h = n / 2;
    let mut out = vec![0u8; h * h];
    for y in 0..h {
        for x in 0..h {
            let s = u32::from(r[2 * y * n + 2 * x])
                + u32::from(r[2 * y * n + 2 * x + 1])
                + u32::from(r[(2 * y + 1) * n + 2 * x])
                + u32::from(r[(2 * y + 1) * n + 2 * x + 1]);
            let m = ((s + 2) / 4) as u8;
            // Keep "something covers" visible.
            out[y * h + x] = if m == 0 && s > 0 { 1 } else { m };
        }
    }
    out
}

fn pack(r: &[u8]) -> Raster {
    r.chunks(2)
        .map(|c| c[0] << 4 | c.get(1).copied().unwrap_or(0))
        .collect()
}

/// The stored bytes of one raster under `v`, and its edge in samples.
fn stored(r: &[u8], v: Variant) -> (Raster, usize) {
    let n = RASTER;
    match v {
        Variant::Base => (r.to_vec(), n),
        Variant::Q4Byte => (r.iter().map(|b| quant4(*b)).collect(), n),
        Variant::Q4Pack => (pack(&r.iter().map(|b| quant4(*b)).collect::<Vec<_>>()), n),
        Variant::R128 => (halve(r, n), n / 2),
        Variant::R128Q4Pack => (
            pack(&halve(r, n).iter().map(|b| quant4(*b)).collect::<Vec<_>>()),
            n / 2,
        ),
    }
}

/// The 8-bit samples a shader would read back (before upsampling).
fn restored(r: &[u8], v: Variant) -> (Raster, usize) {
    let n = RASTER;
    let dq = |b: u8| {
        if b == 0 {
            0
        } else {
            (u32::from(b) * 255 / 15).max(1) as u8
        }
    };
    match v {
        Variant::Base => (r.to_vec(), n),
        Variant::Q4Byte | Variant::Q4Pack => (r.iter().map(|b| dq(quant4(*b))).collect(), n),
        Variant::R128 => (halve(r, n), n / 2),
        Variant::R128Q4Pack => (halve(r, n).iter().map(|b| dq(quant4(*b))).collect(), n / 2),
    }
}

fn payload(t: &Tile, v: Variant) -> Vec<u8> {
    let mut bare = t.clone();
    bare.rasters.clear();
    let mut out = encode_raw(&bare);
    for (l, r) in &t.rasters {
        let r = r.to_coverage();
        out.push(l.kind as u8);
        if l.kind.has_tech() {
            out.push((l.tech as u8).wrapping_add(1));
        }
        out.extend_from_slice(&stored(&r[..], v).0);
    }
    out
}

fn zstd3(data: &[u8]) -> usize {
    zstd::bulk::compress(data, 3).map_or(usize::MAX, |c| c.len() + 4)
}

/// Bilinear upsample of an `sn` x `sn` raster to `dn` x `dn` (texel centres).
fn upsample(src: &[u8], sn: usize, dn: usize) -> Vec<u8> {
    let mut out = vec![0u8; dn * dn];
    let at = |x: i64, y: i64| {
        f64::from(
            src[(y.clamp(0, sn as i64 - 1) as usize) * sn + x.clamp(0, sn as i64 - 1) as usize],
        )
    };
    for y in 0..dn {
        for x in 0..dn {
            let fx = (x as f64 + 0.5) * sn as f64 / dn as f64 - 0.5;
            let fy = (y as f64 + 0.5) * sn as f64 / dn as f64 - 0.5;
            let (x0, y0) = (fx.floor() as i64, fy.floor() as i64);
            let (tx, ty) = (fx - x0 as f64, fy - y0 as f64);
            let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
            let bot = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
            out[y * dn + x] = (top * (1.0 - ty) + bot * ty).round() as u8;
        }
    }
    out
}

fn write_png(path: &PathBuf, w: usize, h: usize, gray: &[u8]) {
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(gray).unwrap();
}

#[test]
#[ignore = "needs SC_TILES_ARCHIVE"]
fn variants() {
    let Ok(path) = std::env::var("SC_TILES_ARCHIVE") else {
        return;
    };
    let a = Archive::open(std::path::Path::new(&path)).unwrap();
    let meta = ClientMeta::of(a.meta());
    let route = route_tiles(&meta, (2048, 1536));
    let zmax = a.meta().world.zmax;
    let limits = Limits::default();
    let load = |id: TileId| {
        a.get(id, sc_tiles::PLACEMENT)
            .and_then(|b| decode(b, &limits).ok())
    };
    let coarse: Vec<TileId> = route.iter().copied().filter(|t| t.z < zmax).collect();
    let archive_total: usize = route
        .iter()
        .filter_map(|t| a.get(*t, sc_tiles::PLACEMENT))
        .map(<[u8]>::len)
        .sum();
    let archive_coarse: usize = coarse
        .iter()
        .filter_map(|t| a.get(*t, sc_tiles::PLACEMENT))
        .map(<[u8]>::len)
        .sum();
    println!(
        "route tiles {} (coarse {}), archive bytes {archive_total}, coarse {archive_coarse}",
        route.len(),
        coarse.len()
    );
    let max_z = coarse.iter().map(|t| t.z).max().unwrap_or(0);
    for v in VARIANTS {
        let mut per_level = vec![0usize; usize::from(max_z) + 1];
        for id in &coarse {
            if let Some(t) = load(*id) {
                per_level[usize::from(id.z)] += zstd3(&payload(&t, v));
            }
        }
        println!(
            "{v:?}: coarse bytes {} per level {per_level:?}",
            per_level.iter().sum::<usize>()
        );
    }
    // Trained dictionary per level on the base payload of the other tiles of that level.
    for dict_size in [16 << 10, 64 << 10] {
        for v in [Variant::Base, Variant::R128Q4Pack] {
            let mut total = 0usize;
            let mut dicts = 0usize;
            let mut row = Vec::new();
            for z in 0..=max_z {
                let on_route: Vec<TileId> = coarse.iter().copied().filter(|t| t.z == z).collect();
                let samples: Vec<Vec<u8>> = a
                    .ids()
                    .filter(|t| t.1 == sc_tiles::PLACEMENT)
                    .map(|t| t.0)
                    .filter(|t| t.z == z && !on_route.contains(t))
                    .step_by(7)
                    .take(4000)
                    .filter_map(load)
                    .map(|t| payload(&t, v))
                    .collect();
                let plain: usize = on_route
                    .iter()
                    .filter_map(|id| load(*id))
                    .map(|t| zstd3(&payload(&t, v)))
                    .sum();
                let trained = if samples.len() >= 16 {
                    zstd::dict::from_samples(&samples, dict_size).ok()
                } else {
                    None
                };
                if let Some(d) = trained {
                    let mut c = zstd::bulk::Compressor::with_dictionary(3, &d).unwrap();
                    let with: usize = on_route
                        .iter()
                        .filter_map(|id| load(*id))
                        .map(|t| {
                            c.compress(&payload(&t, v))
                                .map_or(usize::MAX, |b| b.len() + 4)
                        })
                        .sum();
                    // Use the dictionary only where it wins, counting its size once.
                    if with + d.len() < plain {
                        total += with;
                        dicts += d.len();
                        row.push(format!("z{z}: {plain} -> {with} (+{} dict)", d.len()));
                        continue;
                    }
                    row.push(format!(
                        "z{z}: {plain} (dict {with} + {} does not pay)",
                        d.len()
                    ));
                } else {
                    row.push(format!(
                        "z{z}: {plain} (too few samples: {})",
                        samples.len()
                    ));
                }
                total += plain;
            }
            println!(
                "dict {dict_size} on {v:?}: coarse bytes {total} plus dictionaries {dicts} = {}; {}",
                total + dicts,
                row.join("; ")
            );
        }
    }
    // Error of the variants against the 8-bit raster, over every raster of the route.
    for v in VARIANTS {
        let (mut sum, mut max, mut n) = (0u64, 0u8, 0u64);
        for id in &coarse {
            let Some(t) = load(*id) else { continue };
            for (_, r) in &t.rasters {
                let r = r.to_coverage();
                let (rs, sn) = restored(&r[..], v);
                let up = if sn == RASTER {
                    rs
                } else {
                    upsample(&rs, sn, RASTER)
                };
                for (x, y) in up.iter().zip(r.iter()) {
                    let d = x.abs_diff(*y);
                    sum += u64::from(d);
                    max = max.max(d);
                    n += 1;
                }
            }
        }
        println!(
            "{v:?}: mean abs error {:.3}, max {max} (of 255)",
            sum as f64 / n.max(1) as f64
        );
    }
    // PNG montages: base | 4-bit | 128 | 128 + 4-bit, shader-style bilinear to 512.
    if let Ok(dir) = std::env::var("SC_TILES_PNG_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        for z in 3..=5u8.min(max_z) {
            let mut ids: Vec<(usize, TileId)> = coarse
                .iter()
                .copied()
                .chain(
                    crate::build::tile_ids(&a)
                        .into_iter()
                        .filter(|t| t.z == z)
                        .take(400),
                )
                .filter(|t| t.z == z)
                .filter_map(|id| {
                    load(id).map(|t| {
                        (
                            t.rasters
                                .iter()
                                .map(|(_, r)| r.to_coverage().iter().filter(|b| **b > 0).count())
                                .sum::<usize>(),
                            id,
                        )
                    })
                })
                .collect();
            ids.sort_by(|p, q| q.0.cmp(&p.0).then(p.1.cmp(&q.1)));
            ids.dedup();
            for (_, id) in ids.into_iter().take(3) {
                let Some(t) = load(id) else { continue };
                for (layer, r) in &t.rasters {
                    let r = r.to_coverage();
                    let w = 512 * 4 + 3 * 8;
                    let mut img = vec![255u8; w * 512];
                    for (i, v) in [
                        Variant::Base,
                        Variant::Q4Byte,
                        Variant::R128,
                        Variant::R128Q4Pack,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let (rs, sn) = restored(&r[..], v);
                        let up = upsample(&rs, sn, 512);
                        for y in 0..512 {
                            for x in 0..512 {
                                img[y * w + i * 520 + x] = 255 - up[y * 512 + x];
                            }
                        }
                    }
                    let name = format!("z{}_x{}_y{}_{:?}.png", id.z, id.x, id.y, layer);
                    write_png(&dir.join(name), w, 512, &img);
                }
            }
        }
    }
}

/// The mean instance coverage of one raster tile against the area of the instances under it.
/// `SC_TILES_ARCHIVE=<file> SC_TILES_TILE=z/x/y cargo nextest run -p sc-tiles --run-ignored only
/// density --no-capture`.
#[test]
#[ignore = "needs SC_TILES_ARCHIVE"]
fn density() {
    let (Ok(path), Ok(tile)) = (
        std::env::var("SC_TILES_ARCHIVE"),
        std::env::var("SC_TILES_TILE"),
    ) else {
        return;
    };
    let p: Vec<u32> = tile.split('/').map(|v| v.parse().unwrap()).collect();
    let id = TileId {
        z: p[0] as u8,
        x: p[1],
        y: p[2],
    };
    let a = Archive::open(std::path::Path::new(&path)).unwrap();
    let world = a.meta().world;
    let limits = Limits::default();
    let t = decode(a.get(id, sc_tiles::PLACEMENT).unwrap(), &limits).unwrap();
    let b = id.bounds(&world);
    let tile_area = ((b[2] - b[0]) * (b[3] - b[1])) as f64;
    for (layer, r) in &t.rasters {
        let r = r.to_coverage();
        let mean = r.iter().map(|v| f64::from(*v)).sum::<f64>() / r.len() as f64 / 255.0;
        let nonzero = r.iter().filter(|v| **v > 0).count() as f64 / r.len() as f64;
        let full = r.iter().filter(|v| **v == 255).count() as f64 / r.len() as f64;
        // Expected: the area of the features of that layer in the vector tiles below.
        let mut area = 0f64;
        let zmax = world.zmax;
        let n = 1u32 << (zmax - id.z);
        for dy in 0..n {
            for dx in 0..n {
                let c = TileId {
                    z: zmax,
                    x: (id.x << (zmax - id.z)) + dx,
                    y: (id.y << (zmax - id.z)) + dy,
                };
                let Some(bytes) = a.get(c, sc_tiles::PLACEMENT) else {
                    continue;
                };
                let ct = decode(bytes, &limits).unwrap();
                let cb = c.bounds(&world);
                for (l, feats) in &ct.vectors {
                    if l != layer {
                        continue;
                    }
                    for f in feats {
                        let w = (i64::from(f.rect[2]).min(cb[2]) - i64::from(f.rect[0]).max(cb[0]))
                            .max(0);
                        let h = (i64::from(f.rect[3]).min(cb[3]) - i64::from(f.rect[1]).max(cb[1]))
                            .max(0);
                        area += (w * h) as f64;
                    }
                }
            }
        }
        println!(
            "{layer:?}: mean raster {mean:.4}, expected density {:.4}, nonzero samples {nonzero:.4}, full samples {full:.4}",
            area / tile_area
        );
    }
}
