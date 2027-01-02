use std::collections::BTreeMap;
use std::sync::Arc;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{FootprintId, LayerId, LibCellId};
use craft_db::library::{
    DelayKind, Footprint, Library, Master, MasterClass, MasterPin, PinDirection, PinThresholds,
    PinUse, Shape, Site, SiteClass, Symmetry,
};
use craft_db::{BlockageKind, Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir};
use sc_tiles::{Archive, BuildOptions, Kind, Layer, Limits, TileId, build, decode, kind};

const CELL: Point = Point { x: 100, y: 200 };

pub(crate) fn libset_for_tests() -> LibSet {
    libset()
}

fn libset() -> LibSet {
    let pin = MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: "A".into(),
        direction: PinDirection::Input,
        use_: PinUse::Signal,
        cap_ff: 1.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        function: None,
        three_state: None,
        shapes: vec![Shape {
            mask: None,
            layer: LayerId::new(0),
            rect: Rect::new(Point { x: 10, y: 20 }, Point { x: 30, y: 60 }),
        }],
        thresholds: PinThresholds::default(),
        max_fanout: None,
        fanout_load: None,
        pad: None,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: Default::default(),
        power_down: None,
        low_power: Default::default(),
        pulse: Default::default(),
    };
    let master = Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: "CELL".into(),
        class: MasterClass::Core,
        size: CELL,
        site: None,
        symmetry: Symmetry::default(),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins: vec![pin],
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: Default::default(),
    };
    let mut slim = master.clone();
    slim.name = "SLIM".into();
    slim.size = Point { x: 10, y: 200 };
    slim.pins.clear();
    let mut mac = master.clone();
    mac.name = "ZMAC".into();
    mac.size = Point { x: 3000, y: 2000 };
    mac.pins.clear();
    let mut tiny = master.clone();
    tiny.name = "TINY".into();
    tiny.pins[0].shapes[0].rect = Rect::new(Point { x: 10, y: 10 }, Point { x: 12, y: 12 });
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
        name: "t".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: vec![craft_db::library::Layer {
            masks: None,
            name: "met1".into(),
            kind: craft_db::library::LayerKind::Routing,
            direction: Some(craft_db::library::Direction::Horizontal),
            pitch: Point { x: 340, y: 340 },
            offset: Point { x: 170, y: 170 },
            width: 140,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        }],
        sites: vec![Site {
            name: "unit".into(),
            class: SiteClass::Core,
            size: Point { x: 100, y: 200 },
            symmetry: Symmetry::default(),
        }],
        masters: vec![master, slim, tiny, mac],
        families: Vec::new(),
        footprints: vec![Footprint {
            members: (0..4).map(LibCellId::new).collect(),
        }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "t.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

pub(crate) struct Placed {
    pub(crate) at: Point,
    pub(crate) orient: Orient,
}

/// A design with a die of 100000 DBU and `at` instances.
pub(crate) fn design(die: Option<i32>, placed: &[Placed], unplaced: usize) -> craft_db::Design {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let master = MasterRef::LibCell(LibCellId::new(0));
    for (i, p) in placed.iter().enumerate() {
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, &format!("u{i}"), top, master)
            .unwrap();
        t.add_pin(inst, "A").unwrap();
        t.place(inst, p.at, p.orient, PlaceStatus::Placed).unwrap();
    }
    for i in 0..unplaced {
        t.add_inst(craft_db::ROOT_SCOPE, &format!("x{i}"), top, master)
            .unwrap();
    }
    if let Some(d) = die {
        t.set_die(Some(Rect::new(Point { x: 0, y: 0 }, Point { x: d, y: d })))
            .unwrap();
        t.add_row(
            "r0",
            "unit",
            Point { x: 0, y: 0 },
            Orient::N,
            100,
            Point { x: 100, y: 0 },
        );
        let port = t.add_port(top, "p", None, PortDir::Input).unwrap();
        let io = t.add_io_pin(port).unwrap();
        t.set_io_pin_shape(
            io,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 50, y: 50 }),
        )
        .unwrap();
        t.place_io_pin(io, Point { x: 500, y: 500 }, Orient::N, PlaceStatus::Fixed)
            .unwrap();
        t.add_blockage(
            BlockageKind::Placement,
            Rect::new(Point { x: 1000, y: 1000 }, Point { x: 90000, y: 3000 }),
            0.0,
            None,
        )
        .unwrap();
    }
    let _ = t.commit("d");
    db.snapshot().design
}

/// Every tile with at least one blob, in order.
pub(crate) fn tile_ids(a: &Archive) -> Vec<TileId> {
    let mut v: Vec<TileId> = a.ids().map(|x| x.0).collect();
    v.dedup();
    v
}

/// The tile with the blobs of all its groups put together, or `None` when it has none.
pub(crate) fn merged(a: &Archive, id: TileId) -> Option<sc_tiles::Tile> {
    let mut tile = sc_tiles::Tile {
        id,
        vectors: Vec::new(),
        rasters: Vec::new(),
        labels: Vec::new(),
    };
    let mut any = false;
    for g in &a.meta().groups {
        let Some(bytes) = a.get(id, *g) else { continue };
        let part = decode(bytes, &Limits::default()).unwrap();
        any = true;
        tile.vectors.extend(part.vectors);
        tile.rasters.extend(part.rasters);
        tile.labels.extend(part.labels);
    }
    tile.vectors.sort_by_key(|v| v.0);
    tile.rasters.sort_by_key(|r| r.0);
    any.then_some(tile)
}

fn make(d: &craft_db::Design) -> (Archive, sc_tiles::BuildReport) {
    let mut out = Vec::new();
    let report = build(d, &mut out, &BuildOptions::default()).unwrap();
    (Archive::from_bytes(out).unwrap(), report)
}

pub(crate) fn grid_instances(n: i32) -> Vec<Placed> {
    let mut v = Vec::new();
    for i in 0..n {
        for j in 0..n {
            v.push(Placed {
                at: Point {
                    x: 1000 + i * 1777 + 3,
                    y: 2000 + j * 1313 + 5,
                },
                orient: if (i + j) % 2 == 0 {
                    Orient::N
                } else {
                    Orient::FS
                },
            });
        }
    }
    v
}

#[test]
fn small_design_vector_at_zmax_raster_at_0() {
    let placed = grid_instances(12);
    let d = design(Some(100_000), &placed, 3);
    let (a, report) = make(&d);
    let meta = a.meta();
    let w = meta.world;
    assert_eq!(w.origin, [0, 0]);
    assert_eq!(w.log2_side, 17);
    assert_eq!(w.zmax, 5);
    assert_eq!(meta.die, Some([0, 0, 100_000, 100_000]));
    let note = |name: &str| {
        report
            .notes
            .iter()
            .find(|n| n.0 == name)
            .map(|n| n.1)
            .unwrap_or(0)
    };
    assert_eq!(note("unplaced_instances"), 3);

    // Collect instances at zmax.
    let mut seen: BTreeMap<u64, (Vec<i32>, Vec<TileId>)> = BTreeMap::new();
    for id in crate::build::tile_ids(&a)
        .into_iter()
        .filter(|i| i.z == w.zmax)
    {
        let tile = crate::build::merged(&a, id).unwrap();
        for (layer, feats) in &tile.vectors {
            if *layer != Layer::INSTANCES {
                continue;
            }
            for f in feats {
                let e = seen.entry(f.object).or_insert((f.rect.to_vec(), vec![]));
                assert_eq!(e.0, f.rect.to_vec(), "same rect in every tile");
                e.1.push(id);
            }
        }
        assert!(
            !tile.rasters.iter().any(|(l, _)| *l == Layer::INSTANCES),
            "instances are vectors at zmax"
        );
    }
    assert_eq!(seen.len(), placed.len());
    for (i, p) in placed.iter().enumerate() {
        let object = kind::object(kind::INSTANCE, i as u32);
        let (rect, tiles) = &seen[&object];
        // Both orientations used here keep the 100 x 200 box.
        let want = [p.at.x, p.at.y, p.at.x + 100, p.at.y + 200];
        assert_eq!(rect, &want.to_vec());
        let mut expect = Vec::new();
        let n = 1u32 << w.zmax;
        for y in 0..n {
            for x in 0..n {
                let id = TileId { z: w.zmax, x, y };
                let b = id.bounds(&w);
                if i64::from(want[0]) < b[2]
                    && i64::from(want[2]) > b[0]
                    && i64::from(want[1]) < b[3]
                    && i64::from(want[3]) > b[1]
                {
                    expect.push(id);
                }
            }
        }
        let mut got = tiles.clone();
        got.sort();
        assert_eq!(got, expect, "instance {i}");
    }

    // Level 0 is a raster with some coverage and no instance vectors.
    let root = merged(&a, TileId { z: 0, x: 0, y: 0 }).unwrap();
    let (_, raster) = root
        .rasters
        .iter()
        .find(|(l, _)| *l == Layer::INSTANCES)
        .expect("instance raster at level 0");
    let sum: u64 = raster.to_coverage().iter().map(|b| u64::from(*b)).sum();
    assert!(sum > 0);
    assert!(
        !root
            .vectors
            .iter()
            .any(|(l, v)| *l == Layer::INSTANCES && !v.is_empty())
    );
    // Rows, pins and the blockage exist too.
    for l in [
        Layer::ROWS,
        Layer::on(Kind::Pins, 0),
        Layer::on(Kind::IoPins, Layer::NONE),
        Layer::BLOCKAGES,
    ] {
        assert!(
            root.rasters.iter().any(|(x, _)| *x == l) || root.vectors.iter().any(|(x, _)| *x == l),
            "{l:?} missing at level 0"
        );
    }
    // Per-level stats cover every level.
    assert_eq!(report.levels.len(), usize::from(w.zmax) + 1);
    // The root has one blob per group: the placement layers and each technology layer in use.
    assert_eq!(report.levels[0].tiles, a.meta().groups.len() as u64);
}

#[test]
fn stacked_cells_stay_vector_at_zmax_and_are_reported() {
    let placed: Vec<Placed> = (0..100_000)
        .map(|_| Placed {
            at: Point { x: 5000, y: 5000 },
            orient: Orient::N,
        })
        .collect();
    let d = design(Some(100_000), &placed, 0);
    let (a, report) = make(&d);
    let w = a.meta().world;
    let id = TileId {
        z: w.zmax,
        x: (5000 / w.tile_side(w.zmax)) as u32,
        y: (5000 / w.tile_side(w.zmax)) as u32,
    };
    let tile = crate::build::merged(&a, id).unwrap();
    assert!(!tile.rasters.iter().any(|(l, _)| *l == Layer::INSTANCES));
    let vec_count: usize = tile
        .vectors
        .iter()
        .filter(|(l, _)| *l == Layer::INSTANCES)
        .map(|(_, v)| v.len())
        .sum();
    assert_eq!(vec_count, 100_000, "never truncated");
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.0 == "zmax_tiles_over_feature_cap" && n.1 >= 1)
    );
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.0 == "zmax_max_features_in_a_tile" && n.1 == 100_000)
    );
    // Above zmax the layer is a raster in every tile.
    let above = TileId {
        z: w.zmax - 1,
        x: id.x / 2,
        y: id.y / 2,
    };
    let tile = crate::build::merged(&a, above).unwrap();
    assert!(tile.rasters.iter().any(|(l, _)| *l == Layer::INSTANCES));
}

/// Cells of 100 x 200 DBU would be vectors from level 4 on; one 10 DBU wide cell far away would
/// not. Every tile of a level must agree.
#[test]
fn neighbouring_tiles_of_a_level_share_one_representation() {
    let cell = |x, y| (x, y, 0u32);
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    // 8 ordinary cells spread over the die, one slim cell, one macro.
    let mut at = Vec::new();
    for i in 0..8 {
        at.push(cell(3000 + i * 11_000, 4000 + i * 9_000));
    }
    at.push((95_000, 95_000, 1));
    at.push((50_000, 60_000, 3));
    for (i, (x, y, m)) in at.iter().enumerate() {
        let inst = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("u{i}"),
                top,
                MasterRef::LibCell(LibCellId::new(*m)),
            )
            .unwrap();
        t.place(inst, Point { x: *x, y: *y }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    t.set_die(Some(Rect::new(
        Point { x: 0, y: 0 },
        Point {
            x: 100_000,
            y: 100_000,
        },
    )))
    .unwrap();
    t.add_blockage(
        BlockageKind::Placement,
        Rect::new(Point { x: 1000, y: 1000 }, Point { x: 90000, y: 3000 }),
        0.0,
        None,
    )
    .unwrap();
    let _ = t.commit("d");
    let d = db.snapshot().design;
    let (a, report) = make(&d);
    let w = a.meta().world;
    assert_eq!(w.zmax, 5);
    let from = |l: Layer| report.vector_from.iter().find(|v| v.0 == l).unwrap().1;
    // the slim cell is 10 DBU: 4 px needs level 7 > zmax, so the layer is vector at zmax only
    assert_eq!(from(Layer::INSTANCES), w.zmax);
    // Per level and layer: one representation in all tiles.
    for z in 0..=w.zmax {
        for layer in [
            Layer::ROWS,
            Layer::INSTANCES,
            Layer::on(Kind::Pins, 0),
            Layer::BLOCKAGES,
        ] {
            let mut kinds = std::collections::BTreeSet::new();
            for id in crate::build::tile_ids(&a).into_iter().filter(|i| i.z == z) {
                let tile = crate::build::merged(&a, id).unwrap();
                let r = tile.rasters.iter().any(|(l, _)| *l == layer);
                let v = tile
                    .vectors
                    .iter()
                    .any(|(l, f)| *l == layer && !f.is_empty());
                if r || v {
                    // vector only, or raster (with or without an overlay)
                    kinds.insert(r);
                }
            }
            assert!(
                kinds.len() <= 1,
                "level {z} {layer:?} mixes vector and raster tiles"
            );
        }
    }
    // Level 4: instances are rasters in every tile; the macro (2000 DBU > 4 rows) and the
    // blockage stay vectors on top, the ordinary and the slim cells do not.
    let mut overlay = Vec::new();
    let mut tiles_with = 0;
    for id in crate::build::tile_ids(&a).into_iter().filter(|i| i.z == 4) {
        let tile = crate::build::merged(&a, id).unwrap();
        if tile.rasters.iter().any(|(l, _)| *l == Layer::INSTANCES) {
            tiles_with += 1;
        }
        for (l, f) in &tile.vectors {
            if *l == Layer::INSTANCES {
                overlay.extend(f.iter().map(|x| x.rect[3] - x.rect[1]));
            }
        }
    }
    assert!(tiles_with >= 3, "{tiles_with}");
    assert!(
        !overlay.is_empty() && overlay.iter().all(|h| *h == 2000),
        "{overlay:?}"
    );
    let blockage_overlay = crate::build::tile_ids(&a)
        .into_iter()
        .filter(|i| i.z == 4)
        .any(|id| {
            let tile = crate::build::merged(&a, id).unwrap();
            tile.vectors
                .iter()
                .any(|(l, f)| *l == Layer::BLOCKAGES && !f.is_empty())
        });
    assert!(blockage_overlay);
}

#[test]
fn no_die_builds_and_reports() {
    let placed = grid_instances(3);
    let d = design(None, &placed, 1);
    let (a, report) = make(&d);
    assert_eq!(a.meta().die, None);
    assert!(report.notes.iter().any(|n| n.0 == "no_die" && n.1 == 1));
    assert!(!crate::build::tile_ids(&a).is_empty());
    // The world covers the placed instances.
    let w = a.meta().world;
    assert!(w.side() >= 2 * 1777 + 100);
}

#[test]
fn empty_design_builds_an_empty_archive() {
    let d = design(None, &[], 0);
    let (a, _) = make(&d);
    assert_eq!(crate::build::tile_ids(&a).len(), 0);
}

#[test]
fn archive_bytes_do_not_depend_on_thread_count() {
    let d = design(Some(100_000), &grid_instances(20), 0);
    let run = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let mut out = Vec::new();
        pool.install(|| build(&d, &mut out, &BuildOptions::default()).unwrap());
        out
    };
    let one = run(1);
    let four = run(4);
    assert!(one.len() > 200);
    assert!(one == four, "archives differ between 1 and 4 threads");
}

#[test]
fn tiny_pin_is_an_exact_vector_at_zmax() {
    // One TINY cell (pin shape 2 x 2 DBU at cell offset 10,10) next to the usual grid.
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let inst = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "u",
            top,
            MasterRef::LibCell(LibCellId::new(2)),
        )
        .unwrap();
    let pin = t.add_pin(inst, "A").unwrap();
    t.place(
        inst,
        Point { x: 5000, y: 7000 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    t.set_die(Some(Rect::new(
        Point { x: 0, y: 0 },
        Point {
            x: 100_000,
            y: 100_000,
        },
    )))
    .unwrap();
    let _ = t.commit("d");
    let d = db.snapshot().design;
    let (a, _) = make(&d);
    let w = a.meta().world;
    let ts = w.tile_side(w.zmax);
    let id = TileId {
        z: w.zmax,
        x: (5010 / ts) as u32,
        y: (7010 / ts) as u32,
    };
    let tile = crate::build::merged(&a, id).unwrap();
    let feats = &tile
        .vectors
        .iter()
        .find(|(l, _)| *l == Layer::on(Kind::Pins, 0))
        .unwrap()
        .1;
    assert_eq!(feats.len(), 1);
    assert_eq!(feats[0].rect, [5010, 7010, 5012, 7012]);
    assert_eq!(feats[0].object, kind::object(kind::PIN, pin.raw()));
    assert!(
        !tile
            .rasters
            .iter()
            .any(|(l, _)| *l == Layer::on(Kind::Pins, 0))
    );
}

#[test]
fn an_opened_archive_survives_truncation_of_its_file() {
    let d = design(Some(100_000), &grid_instances(12), 0);
    let mut bytes = Vec::new();
    build(&d, &mut bytes, &BuildOptions::default()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sctiles");
    std::fs::write(&path, &bytes).unwrap();
    let archive = Archive::open(&path).unwrap();
    let before: Vec<_> = archive
        .ids()
        .map(|(id, g)| (id, g, archive.get(id, g).unwrap().to_vec()))
        .collect();
    assert!(before.len() > 1);
    // The private copy is unlinked: the directory still holds only the archive.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    // Another handle shortens the file in place after the open.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(1)
        .unwrap();
    for (id, g, blob) in &before {
        assert_eq!(archive.get(*id, *g).unwrap(), blob.as_slice());
    }
}
