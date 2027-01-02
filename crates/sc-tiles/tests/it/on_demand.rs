//! Tiles that are built when they are asked for, against those of the whole pyramid.

use craft_db::Design;
use sc_tiles::{
    Archive, BuildOptions, Kind, Layer, Limits, Meta, Spill, Survey, Tile, TileBlobs, TileId,
    build, build_tiles, build_tiles_with, decode,
};

use crate::build::{design, grid_instances};
use crate::layers::{MET1, MET2, design_with, one_macro, routed, seg};

fn cap(feature_cap: usize) -> BuildOptions {
    BuildOptions {
        feature_cap,
        ..BuildOptions::default()
    }
}

fn pyramid(d: &Design, opts: &BuildOptions) -> Archive {
    let mut out = Vec::new();
    build(d, &mut out, opts).unwrap();
    Archive::from_bytes(out).unwrap()
}

/// Every address of the grid of `meta`.
fn addresses(meta: &Meta) -> Vec<TileId> {
    (0..=meta.world.zmax)
        .flat_map(|z| (0..1u32 << z).flat_map(move |y| (0..1u32 << z).map(move |x| (z, x, y))))
        .map(|(z, x, y)| TileId { z, x, y })
        .collect()
}

fn tile(blob: &[u8]) -> Tile {
    decode(blob, &Limits::default()).unwrap()
}

/// Wires of two layers that lie over one another in a die of `side`: rows of long ones, short ones
/// at random places, and some that are drawn several times.
fn overlaps(side: i32) -> Design {
    let mut state = 1u64;
    let mut next = move |n: i32| {
        // The generator of Lehmer: the same numbers in each run.
        state = state * 48_271 % 0x7fff_ffff;
        i32::try_from(state % u64::from(n.unsigned_abs())).unwrap()
    };
    let near = side.min(20_000);
    design_with(|t, net| {
        let hi = craft_core::geom::Point { x: side, y: side };
        let lo = craft_core::geom::Point { x: 0, y: 0 };
        t.set_die(Some(craft_core::geom::Rect::new(lo, hi)))
            .unwrap();
        for i in 0..1500 {
            let layer = if i % 2 == 0 { MET1 } else { MET2 };
            let (x, y) = (next(near / 2), next(near / 2));
            let (long, width) = (next(900) + 40, 2 * (next(60) + 9));
            let to = if i % 3 == 0 {
                (x, y + long)
            } else {
                (x + long, y)
            };
            for _ in 0..1 + i % 7 / 5 {
                t.add_seg(seg(net, layer, (x, y), to, width)).unwrap();
            }
        }
        for i in 0..40 {
            let y = 7000 + i * 37;
            t.add_seg(seg(net, MET1, (100, y), (near - 100, y), 70))
                .unwrap();
        }
    })
}

/// Every tile of `d` is the same bytes as in the pyramid. The rasters and the lists compared.
fn same_as_the_pyramid(d: &Design, opts: &BuildOptions) -> [usize; 2] {
    let whole = pyramid(d, opts);
    let survey = Survey::of(d, b"one", opts);
    // The pyramid is not deeper: the levels are those of the instances.
    assert_eq!(survey.meta().world, whole.meta().world);
    let zmax = whole.meta().world.zmax;
    let mut ids: Vec<TileId> = whole.ids().map(|t| t.0).collect();
    // And some that may be empty.
    ids.extend((0..1 << zmax).map(|x| TileId { z: zmax, x, y: 1 }));
    ids.sort_unstable();
    ids.dedup();
    let mut seen = [0; 2];
    for t in build_tiles(d, &survey, &ids) {
        let of_tile = whole.ids().filter(|(id, _)| *id == t.id);
        let want: Vec<u16> = of_tile.map(|x| x.1).collect();
        let groups: Vec<u16> = t.blobs.iter().map(|b| b.0).collect();
        assert_eq!(groups, want, "{:?}", t.id);
        for (group, blob, hash) in &t.blobs {
            let (a, b) = (tile(blob), tile(whole.get(t.id, *group).unwrap()));
            for ((layer, x), (other, y)) in a.rasters.iter().zip(&b.rasters) {
                let at = (0..sc_tiles::RASTER_LEN).find(|i| x.level(*i) != y.level(*i));
                assert_eq!((layer, at), (other, None), "{:?} {group}", t.id);
            }
            assert!(a == b, "{:?} {group}", t.id);
            assert_eq!(blob, whole.get(t.id, *group).unwrap());
            assert_eq!(*hash, whole.hash(t.id, *group).unwrap());
            seen[0] += a.rasters.len();
            seen[1] += a.vectors.len();
        }
    }
    seen
}

#[test]
fn a_tile_that_is_asked_for_is_the_tile_of_the_pyramid() {
    let mut seen = [0; 2];
    for d in [
        design(Some(100_000), &grid_instances(12), 3),
        one_macro(),
        routed(),
    ] {
        let of = same_as_the_pyramid(&d, &BuildOptions::default());
        seen = [seen[0] + of[0], seen[1] + of[1]];
    }
    assert!(seen[0] > 10 && seen[1] > 10, "{seen:?}");
}

#[test]
fn shapes_that_overlap_are_the_raster_of_the_pyramid() {
    // Rasters by size, by the number of shapes at a level, and in a die so large that a region of
    // the grid is over 2^16 units.
    for (side, feature_cap) in [(20_000, 32_768), (20_000, 700), (8_400_000, 32_768)] {
        let seen = same_as_the_pyramid(&overlaps(side), &cap(feature_cap));
        assert!(
            seen[0] > 5 && seen[1] > 20,
            "{side} {feature_cap}: {seen:?}"
        );
    }
}

#[test]
fn a_few_tiles_have_the_rasters_of_all() {
    let d = overlaps(20_000);
    let whole = pyramid(&d, &cap(700));
    let survey = Survey::of(&d, b"one", &cap(700));
    let rasters = |id: TileId| {
        whole
            .ids()
            .filter(|t| t.0 == id)
            .any(|t| !tile(whole.get(id, t.1).unwrap()).rasters.is_empty())
    };
    let mut ids: Vec<TileId> = whole.ids().map(|t| t.0).filter(|id| rasters(*id)).collect();
    ids.dedup();
    assert!(ids.iter().any(|id| id.z > 0), "{ids:?}");
    // One by one, and the finest with the root: not the levels between them.
    let last = *ids.last().unwrap();
    for asked in ids.iter().map(|id| vec![*id]).chain([vec![ids[0], last]]) {
        for t in build_tiles(&d, &survey, &asked) {
            for (group, blob, _) in &t.blobs {
                assert_eq!(blob, whole.get(t.id, *group).unwrap(), "{:?}", t.id);
            }
        }
    }
}

#[test]
fn a_tile_does_not_depend_on_the_tiles_built_with_it_or_the_threads() {
    let d = routed();
    let survey = Survey::of(&d, b"one", &cap(20));
    let ids = addresses(survey.meta());
    let at = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        pool.install(|| build_tiles(&d, &survey, &ids))
    };
    let all = at(1);
    assert_eq!(all, at(4));
    let picked: Vec<&TileBlobs> = all.iter().step_by(7).collect();
    assert!(picked.len() > 3);
    for t in picked {
        assert_eq!(build_tiles(&d, &survey, &[t.id]), std::slice::from_ref(t));
    }
}

#[test]
fn a_level_with_a_tile_over_the_cap_is_a_raster_and_a_finest_tile_alone() {
    // 100 wires, wide enough for a list at every level, in one corner and one in the other.
    let d = design_with(|t, net| {
        for i in 0..100 {
            let (x, y) = (200 + (i % 10) * 700, 300 + (i / 10) * 700);
            t.add_seg(seg(net, MET1, (x, y), (x + 300, y), 300))
                .unwrap();
        }
        t.add_seg(seg(net, MET1, (18_000, 18_000), (18_500, 18_000), 300))
            .unwrap();
    });
    let layer = Layer::on(Kind::Wires, u16::try_from(MET1).unwrap());
    let kinds = |feature_cap: usize, z: u8| {
        let survey = Survey::of(&d, b"one", &cap(feature_cap));
        assert!(survey.meta().world.zmax > z);
        let far = 18_000 / u32::try_from(survey.meta().world.tile_side(z)).unwrap();
        let ids = [0, far].map(|at| TileId { z, x: at, y: at });
        build_tiles(&d, &survey, &ids)
            .iter()
            .map(|t| {
                let blob = &t.blobs.iter().find(|b| b.0 == layer.group()).unwrap().1;
                let t = tile(blob);
                let list = t.vectors.iter().find(|v| v.0 == layer).map(|v| v.1.len());
                (list, t.rasters.iter().any(|r| r.0 == layer))
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds(100, 1), [(Some(100), false), (Some(1), false)]);
    assert_eq!(kinds(99, 1), [(None, true), (None, true)]);
}

#[test]
fn a_wire_that_a_net_has_many_times_covers_its_area_once() {
    let d = design_with(|t, net| {
        for _ in 0..3000 {
            t.add_seg(seg(net, MET1, (4000, 4000), (4400, 4000), 50))
                .unwrap();
        }
    });
    let survey = Survey::of(&d, b"one", &BuildOptions::default());
    let root = TileId { z: 0, x: 0, y: 0 };
    let layer = Layer::on(Kind::Wires, u16::try_from(MET1).unwrap());
    let built = build_tiles(&d, &survey, &[root]);
    let blob = &built[0].blobs.iter().find(|b| b.0 == layer.group());
    let t = tile(&blob.unwrap().1);
    let raster = &t.rasters.iter().find(|r| r.0 == layer).unwrap().1;
    // The wires cover y 3975 to 4025, and the sample of the row y 3968 to 4032.
    let s = survey.meta().world.tile_side(0) / i64::try_from(sc_tiles::RASTER).unwrap();
    assert_eq!(s, 64);
    let row = usize::try_from(4000 / s).unwrap();
    let level = |x: i64| raster.level(row * sc_tiles::RASTER + usize::try_from(x / s).unwrap());
    assert_eq!(level(4600), 0);
    assert_eq!(level(4200), 12, "50 of 64");
}

#[test]
fn an_address_twice_is_built_once_and_one_outside_the_grid_is_empty() {
    let d = routed();
    let survey = Survey::of(&d, b"one", &BuildOptions::default());
    let root = TileId { z: 0, x: 0, y: 0 };
    let zmax = survey.meta().world.zmax;
    let wide = TileId { z: 1, x: 2, y: 0 };
    let deep = TileId {
        z: zmax + 1,
        x: 0,
        y: 0,
    };
    let built = build_tiles(&d, &survey, &[deep, root, wide, root]);
    assert_eq!(
        built.iter().map(|t| t.id).collect::<Vec<_>>(),
        [root, wide, deep]
    );
    assert!(built[0].bytes() > 0);
    assert_eq!(built[1], TileBlobs::empty(wide));
    assert_eq!(built[2], TileBlobs::empty(deep));
    assert!(build_tiles(&d, &survey, &[]).is_empty());
}

#[test]
fn the_metadata_is_that_of_the_pyramid_and_the_content_id_names_the_source() {
    for d in [routed(), one_macro()] {
        let opts = BuildOptions::default();
        let whole = pyramid(&d, &opts).meta().clone();
        let meta = Survey::of(&d, b"one", &opts).meta().clone();
        assert_eq!(
            Meta {
                content_id: whole.content_id,
                group_bytes: whole.group_bytes.clone(),
                tile_count: whole.tile_count,
                ..meta.clone()
            },
            whole
        );
        let id =
            |source: &[u8], opts: &BuildOptions| Survey::of(&d, source, opts).meta().content_id;
        assert_eq!(id(b"one", &opts), meta.content_id);
        assert_ne!(meta.content_id, whole.content_id);
        assert_ne!(id(b"two", &opts), meta.content_id);
        assert_ne!(id(b"one", &cap(7)), meta.content_id);
    }
}

#[test]
fn a_build_whose_pieces_go_to_a_scratch_file_has_the_tiles_of_one_in_memory() {
    let many = design_with(|t, net| {
        for _ in 0..3000 {
            t.add_seg(seg(net, MET1, (4000, 4000), (4400, 4000), 50))
                .unwrap();
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let spill = |budget: usize| Spill {
        dir: Some(dir.path().to_path_buf()),
        budget,
    };
    let mut spilled = 0;
    for (d, opts) in [
        (overlaps(20_000), cap(700)),
        (many, BuildOptions::default()),
    ] {
        let survey = Survey::of(&d, b"one", &opts);
        let ids = addresses(survey.meta());
        let kept = build_tiles(&d, &survey, &ids);
        let out = build_tiles_with(&d, &survey, &ids, &spill(0)).unwrap();
        assert_eq!(out.tiles, kept);
        spilled += out.spilled;
        // Under the budget nothing is written.
        let under = build_tiles_with(&d, &survey, &ids, &spill(usize::MAX)).unwrap();
        assert_eq!((under.tiles, under.spilled), (kept, 0));
    }
    assert!(spilled > 0);
    // The file is unlinked: the folder is empty.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    // A folder that cannot take the file fails the build.
    let d = design_with(|t, net| {
        for _ in 0..3000 {
            t.add_seg(seg(net, MET1, (4000, 4000), (4400, 4000), 50))
                .unwrap();
        }
    });
    let survey = Survey::of(&d, b"one", &BuildOptions::default());
    let gone = Spill {
        dir: Some(dir.path().join("gone")),
        budget: 0,
    };
    let e = build_tiles_with(&d, &survey, &addresses(survey.meta()), &gone).unwrap_err();
    assert_eq!(e.what, "written");
    assert!(e.to_string().contains("gone"), "{e}");
}
