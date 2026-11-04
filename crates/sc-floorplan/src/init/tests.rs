#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::{FootprintId, LibCellId};
use sc_db::library::{
    DelayKind, Direction, Footprint, Layer, LayerKind, Library, Master, MasterClass, Site,
    SiteClass, Symmetry,
};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PortDir};

use super::{InitParams, MacroMode, Plan, init};

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn site(name: &str, class: SiteClass) -> Site {
    site_sized(name, class, 10, 10)
}

fn site_sized(name: &str, class: SiteClass, width: i32, height: i32) -> Site {
    Site {
        name: name.into(),
        class,
        size: p(width, height),
        symmetry: Symmetry::default(),
    }
}

fn layer(name: &str, kind: LayerKind, pitch: i32) -> Layer {
    Layer {
        name: name.into(),
        kind,
        direction: Some(Direction::Horizontal),
        pitch: p(pitch, pitch),
        offset: p(0, 0),
        width: 4,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    }
}

fn master(name: &str, class: MasterClass, size: Point) -> Master {
    Master {
        name: name.into(),
        class,
        size,
        site: Some(sc_core::id::SiteId::new(0)),
        symmetry: Symmetry::default(),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        estimated: false,
        buses: Vec::new(),
        pins: Vec::new(),
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
    }
}

/// Site `unit` (10 by 10 DBU), layers `met1` (pitch 0, no snapping), `met2` (pitch 10),
/// `via1` (a cut layer), cells `c4` (40 by 10 DBU) and `blk` (a block).
fn library(sites: Vec<Site>, extra: Vec<Master>) -> Library {
    let mut masters = vec![
        master("c4", MasterClass::Core, p(40, 10)),
        master("blk", MasterClass::Block, p(100, 100)),
    ];
    masters.extend(extra);
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    Library {
        route: sc_db::library::RouteRules::default(),
        name: "built".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 1,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: sc_db::library::Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        source_units: None,
        inputs: Vec::new(),
        layers: vec![
            layer("met1", LayerKind::Routing, 0),
            layer("met2", LayerKind::Routing, 10),
            layer("via1", LayerKind::Cut, 0),
        ],
        sites,
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    }
}

fn libset(sites: Vec<Site>, extra: Vec<Master>) -> LibSet {
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "built.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library(sites, extra)),
        }],
    )
    .unwrap()
}

/// A design with the library, a top module with `cells` instances of `master` and `ports`
/// input ports.
pub(super) fn design(sites: Vec<Site>, master: &str, cells: usize, ports: usize) -> Db {
    design_with(sites, Vec::new(), master, cells, ports)
}

/// As [`design`], with the masters `extra` added to the library.
fn design_with(
    sites: Vec<Site>,
    extra: Vec<Master>,
    master: &str,
    cells: usize,
    ports: usize,
) -> Db {
    let mut db = Db::new();
    let libs = libset(sites, extra);
    let cell = libs.cell(master).unwrap();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    for i in 0..cells {
        t.add_inst(&format!("u{i}"), top, MasterRef::LibCell(cell))
            .unwrap();
    }
    for i in 0..ports {
        t.add_port(top, &format!("p{i}"), None, PortDir::Input)
            .unwrap();
    }
    let _ = t.commit("design");
    db
}

pub(super) fn unit() -> Vec<Site> {
    vec![site("unit", SiteClass::Core)]
}

pub(super) fn params() -> InitParams {
    InitParams {
        utilisation: 0.5,
        aspect_ratio: 2.0,
        core_margin_um: 0.0,
        site: None,
        io_layer: "met1".into(),
        macros: None,
    }
}

pub(super) fn plan(db: &Db, p: &InitParams) -> Result<Plan, sc_api::diag::Diagnostic> {
    init(&db.snapshot(), p)
}

pub(super) fn code(r: Result<Plan, sc_api::diag::Diagnostic>) -> (String, String) {
    let e = r.unwrap_err();
    (e.code().as_str().to_owned(), e.message)
}

#[test]
fn core_area_from_utilisation_hand_value() {
    // 4 cells of 40 by 10 DBU = 1600 square DBU; at 0.5 the core is 3200. Aspect ratio 2:
    // width sqrt(3200 / 2) = 40 and height 80, which is 4 sites by 8 rows of 10 by 10.
    let db = design(unit(), "c4", 4, 0);
    let plan = plan(&db, &params()).unwrap();
    assert_eq!(plan.cell_area_dbu2, 1600);
    assert_eq!(
        plan.core,
        Rect {
            lo: p(0, 0),
            hi: p(40, 80)
        }
    );
    assert_eq!(plan.die, plan.core);
    assert_eq!(plan.rows.len(), 8);

    // Aspect ratio 1 gives 56.57 by 56.57, rounded up to 6 sites by 6 rows.
    let sq = InitParams {
        aspect_ratio: 1.0,
        ..params()
    };
    let plan = super::init(&db.snapshot(), &sq).unwrap();
    assert_eq!(
        plan.core,
        Rect {
            lo: p(0, 0),
            hi: p(60, 60)
        }
    );
}

#[test]
fn margin_rounds_up_to_whole_sites_and_adds_on_each_side() {
    let db = design(unit(), "c4", 4, 0);
    // 0.015 um at 1000 DBU per um is 15 DBU, rounded up to 2 sites and 2 rows: 20 DBU.
    let with_margin = InitParams {
        core_margin_um: 0.015,
        ..params()
    };
    let plan = plan(&db, &with_margin).unwrap();
    assert_eq!(
        plan.core,
        Rect {
            lo: p(20, 20),
            hi: p(60, 100)
        }
    );
    assert_eq!(
        plan.die,
        Rect {
            lo: p(0, 0),
            hi: p(80, 120)
        }
    );
    assert_eq!(plan.rows[0].origin, p(20, 20));
    assert_eq!(plan.rows[7].origin, p(20, 90));
}

#[test]
fn rows_alternate_orientation() {
    let db = design(unit(), "c4", 4, 0);
    let plan = plan(&db, &params()).unwrap();
    let got: Vec<(&str, Orient, Point)> = plan
        .rows
        .iter()
        .map(|r| (r.name.as_str(), r.orient, r.origin))
        .collect();
    let want = [
        ("ROW_0", Orient::N, p(0, 0)),
        ("ROW_1", Orient::FS, p(0, 10)),
        ("ROW_2", Orient::N, p(0, 20)),
        ("ROW_3", Orient::FS, p(0, 30)),
        ("ROW_4", Orient::N, p(0, 40)),
        ("ROW_5", Orient::FS, p(0, 50)),
        ("ROW_6", Orient::N, p(0, 60)),
        ("ROW_7", Orient::FS, p(0, 70)),
    ];
    assert_eq!(got, want);
    for r in &plan.rows {
        assert_eq!((r.count, r.step, r.site.as_str()), (4, p(10, 0), "unit"));
    }
}

#[test]
fn io_pins_even_and_ordered() {
    // Core 40 by 80, perimeter 240, 8 ports at distances 15, 45, ..., 225.
    let db = design(unit(), "c4", 4, 8);
    let plan = plan(&db, &params()).unwrap();
    let got: Vec<(u32, Point)> = plan.io.iter().map(|i| (i.port.raw(), i.at)).collect();
    let want = [
        (0, p(15, 0)),
        (1, p(40, 5)),
        (2, p(40, 35)),
        (3, p(40, 65)),
        (4, p(25, 80)),
        (5, p(0, 75)),
        (6, p(0, 45)),
        (7, p(0, 15)),
    ];
    assert_eq!(got, want);
    assert_eq!(plan.io_layer.raw(), 0);
    assert_eq!(
        plan.io_shape,
        Rect {
            lo: p(-2, -2),
            hi: p(2, 2)
        }
    );
}

#[test]
fn io_pins_snap_to_the_layer_tracks() {
    let db = design(unit(), "c4", 4, 8);
    let on_met2 = InitParams {
        io_layer: "met2".into(),
        ..params()
    };
    let plan = plan(&db, &on_met2).unwrap();
    let got: Vec<Point> = plan.io.iter().map(|i| i.at).collect();
    let want = [
        p(20, 0),
        p(40, 10),
        p(40, 40),
        p(40, 70),
        p(30, 80),
        p(0, 80),
        p(0, 50),
        p(0, 20),
    ];
    assert_eq!(got, want);
}

#[test]
fn colliding_pins_are_flp0011() {
    let mut sites = unit();
    sites.sort_by(|a, b| a.name.cmp(&b.name));
    let mut lib = library(sites, Vec::new());
    // A pitch of 100 leaves one track per edge: ports 1 and 2 both snap to (40, 0).
    lib.layers[1].pitch = p(100, 100);
    let libs = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "built.sclib".into(),
            digest: [0; 32],
            library: Arc::new(lib),
        }],
    )
    .unwrap();
    let cell = libs.cell("c4").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    for i in 0..4 {
        t.add_inst(&format!("u{i}"), top, MasterRef::LibCell(cell))
            .unwrap();
    }
    for i in 0..8 {
        t.add_port(top, &format!("p{i}"), None, PortDir::Input)
            .unwrap();
    }
    let _ = t.commit("design");
    let (c, m) = code(plan(
        &db,
        &InitParams {
            io_layer: "met2".into(),
            ..params()
        },
    ));
    assert_eq!(c, "FLP0011");
    assert!(
        m.contains("ports p1 and p2 both land on (40, 0)")
            && m.contains("8 pins at this spacing on layer met2"),
        "{m}"
    );
}

#[test]
fn bad_utilisation_is_flp0001() {
    let db = design(unit(), "c4", 4, 0);
    for u in [0.0, -0.5, 1.5, f64::NAN, f64::INFINITY] {
        let (c, m) = code(plan(
            &db,
            &InitParams {
                utilisation: u,
                ..params()
            },
        ));
        assert_eq!(c, "FLP0001", "{u}");
        assert!(m.contains("utilisation") && m.contains("at most 1"), "{m}");
    }
    // A utilisation of 1 is allowed.
    plan(
        &db,
        &InitParams {
            utilisation: 1.0,
            ..params()
        },
    )
    .unwrap();
}

#[test]
fn bad_aspect_ratio_and_margin_are_flp0001() {
    let db = design(unit(), "c4", 4, 0);
    for a in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let (c, m) = code(plan(
            &db,
            &InitParams {
                aspect_ratio: a,
                ..params()
            },
        ));
        assert_eq!(
            (c.as_str(), m.contains("aspect_ratio")),
            ("FLP0001", true),
            "{a}"
        );
    }
    for g in [-0.001, f64::NAN, f64::INFINITY] {
        let (c, m) = code(plan(
            &db,
            &InitParams {
                core_margin_um: g,
                ..params()
            },
        ));
        assert_eq!(
            (c.as_str(), m.contains("core_margin_um")),
            ("FLP0001", true),
            "{g}"
        );
    }
}

#[test]
fn two_core_sites_is_flp0002() {
    let mut sites = vec![site("a", SiteClass::Core), site("b", SiteClass::Core)];
    sites.push(site("pad", SiteClass::Pad));
    let db = design(sites, "c4", 4, 0);
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0002");
    assert!(
        m.contains("2 CORE sites") && m.contains("a, b") && !m.contains("pad"),
        "{m}"
    );
    // Naming one of them works; naming the pad site or an unknown one does not.
    let named = InitParams {
        site: Some("b".into()),
        ..params()
    };
    assert_eq!(plan(&db, &named).unwrap().rows[0].site, "b");
    for bad in ["pad", "zz"] {
        let (c, m) = code(plan(
            &db,
            &InitParams {
                site: Some(bad.into()),
                ..params()
            },
        ));
        assert_eq!(c, "FLP0002");
        assert!(m.contains(bad) && m.contains("a, b"), "{m}");
    }
}

#[test]
fn no_core_site_is_flp0002() {
    let db = design(vec![site("pad", SiteClass::Pad)], "c4", 4, 0);
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0002");
    assert!(m.contains("0 CORE sites") && m.contains("none"), "{m}");
}

#[test]
fn existing_rows_is_flp0004() {
    let mut db = design(unit(), "c4", 4, 2);
    let mut t = db.begin();
    t.add_row("r", "unit", p(0, 0), Orient::N, 1, p(10, 0));
    let _ = t.commit("row");
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0004");
    assert!(m.contains("die: no, rows: 1, I/O pins: 0"), "{m}");
}

#[test]
fn existing_die_or_io_pin_is_flp0004() {
    let mut db = design(unit(), "c4", 4, 2);
    let mut t = db.begin();
    t.set_die(Some(Rect {
        lo: p(0, 0),
        hi: p(1, 1),
    }))
    .unwrap();
    let _ = t.commit("die");
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0004");
    assert!(m.contains("die: yes"), "{m}");

    let mut db = design(unit(), "c4", 4, 2);
    let mut t = db.begin();
    let port = sc_core::id::PortId::new(0);
    t.add_io_pin(port).unwrap();
    let _ = t.commit("pin");
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0004");
    assert!(m.contains("I/O pins: 1"), "{m}");
}

#[test]
fn unknown_io_layer_is_flp0003() {
    let db = design(unit(), "c4", 4, 0);
    for name in ["met9", "via1"] {
        let (c, m) = code(plan(
            &db,
            &InitParams {
                io_layer: name.into(),
                ..params()
            },
        ));
        assert_eq!(c, "FLP0003", "{name}");
        assert!(
            m.contains(name) && m.contains("routing layers: met1, met2"),
            "{m}"
        );
    }
}

#[test]
fn block_instance_is_flp0005() {
    let db = design(unit(), "blk", 2, 0);
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0005");
    assert_eq!(
        m,
        "instance u0 (blk, Block) is not a row-based standard cell; 2 such instances; remove them from the netlist, or set `macros` to place block masters"
    );
}

#[test]
fn pad_cover_and_ring_instances_are_flp0005() {
    for (name, class) in [
        ("padc", MasterClass::Pad),
        ("covc", MasterClass::Cover),
        ("ringc", MasterClass::Ring),
    ] {
        let db = design_with(unit(), vec![master(name, class, p(10, 10))], name, 1, 0);
        let (c, m) = code(plan(&db, &params()));
        assert_eq!(c, "FLP0005", "{name}");
        assert!(m.contains(&format!("({name}, {class:?})")), "{m}");
    }
}

#[test]
fn module_instance_is_flp0006() {
    let mut db = design(unit(), "c4", 4, 0);
    let mut t = db.begin();
    let sub = t.add_module("sub");
    let top = t.design().top.unwrap();
    t.add_inst("h", top, MasterRef::Module(sub)).unwrap();
    let _ = t.commit("sub");
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0006");
    assert_eq!(
        m,
        "instance h is an instance of a module; 1 such instances; flatten the design first"
    );
}

#[test]
fn kept_module_instance_is_flp0018_and_not_flp0006() {
    let mut db = design(unit(), "c4", 4, 0);
    let mut t = db.begin();
    let sub = t.add_module("sub");
    let top = t.design().top.unwrap();
    t.add_inst("h", top, MasterRef::Module(sub)).unwrap();
    sc_db::set_keep(&mut t, "sub", Some(sc_db::Keep::Mib)).unwrap();
    let _ = t.commit("sub");
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0018");
    assert_eq!(
        m,
        "instance h (module sub, kept as Mib) is of a kept definition and has no block master; 1 such instances; clear the marker with design.keep and flatten again"
    );
    // The advice works: clear the marker, flatten, and the plan is made.
    let mut t = db.begin();
    sc_db::set_keep(&mut t, "sub", None).unwrap();
    let _ = t.commit("clear");
    let mut t = db.begin();
    let flat = sc_db::flatten(&mut t).unwrap();
    let _ = t.commit("flatten");
    assert_eq!(flat.scopes, 1);
    let p = plan(&db, &params()).unwrap();
    assert!(p.rows.len() > 1, "{} rows", p.rows.len());
}

#[test]
fn no_cells_is_flp0007() {
    let db = design(unit(), "c4", 0, 3);
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0007");
    assert_eq!(m, "the top module has no cell instance with an area");
}

#[test]
fn huge_die_is_flp0008() {
    let db = design(unit(), "c4", 4, 0);
    let (c, m) = code(plan(
        &db,
        &InitParams {
            utilisation: 1e-18,
            ..params()
        },
    ));
    assert_eq!(c, "FLP0008");
    assert!(
        m.contains("cell area of 1600 square DBU at utilisation 0.000000000000000001"),
        "{m}"
    );
}

#[test]
fn missing_library_or_top_is_reported() {
    let db = Db::new();
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(
        (c.as_str(), m.as_str()),
        ("FLP0009", "the design has no library set")
    );
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset(unit(), Vec::new())).unwrap();
    let _ = t.commit("libs");
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(
        (c.as_str(), m.as_str()),
        ("FLP0010", "the design has no top module")
    );
}

/// A library with the site `unit1` (1 by 1 DBU) and one cell `wide` of `t` by 1 DBU, and the
/// aspect ratio that makes the core `t - 0.5` DBU wide before rounding up to `t` sites. The
/// core is two rows high (the height is 1 DBU and a bit).
fn wide(t: i32) -> (Db, InitParams) {
    let w = master("wide", MasterClass::Core, p(t, 1));
    let db = design_with(
        vec![site_sized("unit1", SiteClass::Core, 1, 1)],
        vec![w],
        "wide",
        1,
        0,
    );
    let half = f64::from(t) - 0.5;
    let params = InitParams {
        utilisation: 1.0,
        aspect_ratio: f64::from(t) / (half * half),
        core_margin_um: 0.0,
        site: None,
        io_layer: "met1".into(),
        macros: None,
    };
    (db, params)
}

#[test]
fn a_die_at_exactly_i32_max_is_allowed() {
    let (db, params) = wide(i32::MAX);
    let plan = plan(&db, &params).unwrap();
    assert_eq!(plan.core.hi.x, i32::MAX);
    assert_eq!(plan.die.hi.x, i32::MAX);
    assert_eq!(plan.rows[0].count, i32::MAX.unsigned_abs());
}

#[test]
fn a_die_one_past_i32_max_is_flp0008() {
    // The same core, but one DBU of margin on each side.
    let (db, params) = wide(i32::MAX);
    let (c, m) = code(plan(
        &db,
        &InitParams {
            core_margin_um: 0.001,
            ..params
        },
    ));
    assert_eq!(c, "FLP0008");
    assert!(m.contains("does not fit the coordinate range"), "{m}");
}

#[test]
fn a_core_that_fits_while_core_plus_margin_does_not_is_flp0008() {
    // 1 DBU of margin: the core ends at 1 + (MAX - 1) = MAX, the die at MAX + 1.
    let (db, params) = wide(i32::MAX - 1);
    let with = InitParams {
        core_margin_um: 0.001,
        ..params
    };
    let (c, _) = code(plan(&db, &with));
    assert_eq!(c, "FLP0008");
    // Without the margin the same design fits.
    let ok = plan(
        &db,
        &InitParams {
            core_margin_um: 0.0,
            ..with
        },
    )
    .unwrap();
    assert_eq!(ok.die.hi.x, i32::MAX - 1);
    // With a 1 DBU margin and one site less, the core ends at MAX - 1 and the die at MAX.
    let (db, params) = wide(i32::MAX - 2);
    let fits = plan(
        &db,
        &InitParams {
            core_margin_um: 0.001,
            ..params
        },
    )
    .unwrap();
    assert_eq!((fits.core.hi.x, fits.die.hi.x), (i32::MAX - 1, i32::MAX));
}

#[test]
fn margin_is_never_below_the_request() {
    let db = design(unit(), "c4", 4, 0);
    // 0.0105 um is 10.5 DBU. Rounded half to even it would be 10 and stay on one site;
    // the ceiling is 11, which is 2 sites (20 DBU).
    let plan = plan(
        &db,
        &InitParams {
            core_margin_um: 0.0105,
            ..params()
        },
    )
    .unwrap();
    assert_eq!(plan.core.lo, p(20, 20));
    // 0.011 um is 11 DBU although 0.011 * 1000 is 11.000000000000002 in f64: the product
    // within the tolerance of a whole number is that number, so the margin is 2 sites too.
    // 0.01 um is exactly 10 DBU and gives one site, not two.
    for (um, want) in [(0.011, 20), (0.01, 10), (0.0, 0)] {
        let got = super::margin_dbu(um, 1000).unwrap();
        assert_eq!((got + 9) / 10 * 10, want, "{um}");
    }
    assert_eq!(super::margin_dbu(0.0105, 1000), Some(11));
    assert_eq!(super::margin_dbu(0.010_000_1, 1000), Some(11));
}

#[test]
fn margin_past_the_coordinate_range_is_flp0014() {
    let db = design(unit(), "c4", 4, 0);
    // 1e9 um at 1000 DBU per um is 1e12 DBU.
    let (c, m) = code(plan(
        &db,
        &InitParams {
            core_margin_um: 1e9,
            ..params()
        },
    ));
    assert_eq!(c, "FLP0014");
    assert!(m.contains("core_margin_um 1000000000"), "{m}");
    assert_eq!(
        super::margin_dbu(f64::from(i32::MAX) / 1000.0, 1000),
        Some(i64::from(i32::MAX))
    );
    assert_eq!(
        super::margin_dbu(f64::from(i32::MAX) / 1000.0 + 0.001, 1000),
        None
    );
}

#[test]
fn too_many_rows_is_flp0012() {
    // Height over width 1e12: the core is 1 site wide and 4e6 rows high at 10 DBU a row.
    let db = design(unit(), "c4", 4, 0);
    let (c, m) = code(plan(
        &db,
        &InitParams {
            aspect_ratio: 1e12,
            utilisation: 1.0,
            ..params()
        },
    ));
    assert_eq!(c, "FLP0012");
    assert!(
        m.contains("4000000 rows") && m.contains("cap of 100000"),
        "{m}"
    );
}

#[test]
fn the_row_cap_is_inclusive() {
    assert!(super::check_rows(super::MAX_ROWS, 1, 1.0, 1.0).is_ok());
    let e = super::check_rows(super::MAX_ROWS + 1, 1, 1.0, 1.0).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0012");
}

#[test]
fn a_site_without_size_is_flp0013() {
    for (w, h) in [(0, 10), (10, 0), (-10, 10)] {
        let db = design(vec![site_sized("unit", SiteClass::Core, w, h)], "c4", 4, 0);
        let (c, m) = code(plan(&db, &params()));
        assert_eq!(c, "FLP0013", "{w}x{h}");
        assert!(m.contains(&format!("{w} by {h} DBU")), "{m}");
    }
}

#[test]
fn edges_without_a_track_give_a_note_with_the_count() {
    let mut lib = library(unit(), Vec::new());
    // Tracks every 1000 DBU from 500: none inside the 40 by 80 core.
    lib.layers[1].pitch = p(1000, 1000);
    lib.layers[1].offset = p(500, 500);
    let libs = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "built.sclib".into(),
            digest: [0; 32],
            library: Arc::new(lib),
        }],
    )
    .unwrap();
    let cell = libs.cell("c4").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    for i in 0..4 {
        t.add_inst(&format!("u{i}"), top, MasterRef::LibCell(cell))
            .unwrap();
    }
    for i in 0..3 {
        t.add_port(top, &format!("p{i}"), None, PortDir::Input)
            .unwrap();
    }
    let _ = t.commit("design");
    let got = plan(
        &db,
        &InitParams {
            io_layer: "met2".into(),
            ..params()
        },
    )
    .unwrap();
    assert_eq!(got.notes.len(), 1);
    assert_eq!(got.notes[0].code().as_str(), "FLP0015");
    assert_eq!(
        got.notes[0].message,
        "3 of 3 I/O pins sit on a core edge with no track of layer met2; they keep the unsnapped location"
    );
    // A layer without a pitch gives no note.
    assert_eq!(plan(&db, &params()).unwrap().notes.len(), 0);
}

/// 4 cells of 40 by 10 and `blocks` instances of the 100 by 100 block `blk` (or of `blkx`, an
/// estimated view of the same size when `estimated`).
fn with_blocks(blocks: usize, estimated: bool) -> Db {
    let mut extra = Vec::new();
    let mut est = master("blkx", MasterClass::Block, p(100, 100));
    est.estimated = true;
    extra.push(est);
    let mut db = design_with(unit(), extra, "c4", 4, 0);
    let libs = db.snapshot().design.libs.clone().unwrap();
    let blk = libs.cell(if estimated { "blkx" } else { "blk" }).unwrap();
    let mut t = db.begin();
    let top = t.design().top.unwrap();
    for i in 0..blocks {
        t.add_inst(&format!("m{i}"), top, MasterRef::LibCell(blk))
            .unwrap();
    }
    let _ = t.commit("blocks");
    db
}

pub(super) fn movable() -> InitParams {
    InitParams {
        macros: Some(MacroMode::Movable),
        ..params()
    }
}

#[test]
fn movable_blocks_add_their_area_to_the_core() {
    // Cells 1600 + blocks 2 * 10000 = 21600 at 0.5: a core of 43200 square DBU. Aspect ratio 2:
    // width sqrt(21600) = 146.97, rounded up to 15 sites; height 293.9, rounded up to 30 rows.
    let db = with_blocks(2, false);
    let plan = plan(&db, &movable()).unwrap();
    assert_eq!(plan.cell_area_dbu2, 1600);
    assert_eq!(plan.macro_area_dbu2, 20_000);
    assert_eq!(plan.macro_count, 2);
    assert_eq!(
        plan.core,
        Rect {
            lo: p(0, 0),
            hi: p(150, 300)
        }
    );
    assert!(
        plan.macros.is_empty(),
        "movable blocks are left to the placer"
    );
    assert_eq!(plan.estimated_masters, Vec::<String>::new());
    assert_eq!(plan.notes.len(), 0);
}

#[test]
fn fixed_blocks_are_packed_along_the_bottom_edge() {
    // The core is 150 by 300: one block fits at x = 0, the next at x = 100 does not (200 > 150),
    // so it starts a shelf above the first, 100 DBU up.
    let db = with_blocks(2, false);
    let p3 = InitParams {
        macros: Some(MacroMode::Fixed),
        ..params()
    };
    let plan = plan(&db, &p3).unwrap();
    let at: Vec<(i32, i32)> = plan.macros.iter().map(|m| (m.at.x, m.at.y)).collect();
    assert_eq!(at, [(0, 0), (0, 100)]);
    let ids: Vec<u32> = plan.macros.iter().map(|m| m.inst.raw()).collect();
    assert_eq!(ids, [4, 5], "instance order, after the four cells");
}

#[test]
fn a_block_larger_than_the_core_is_flp0016() {
    // One 100 by 100 block with cells of area 1600 at utilisation 1 and aspect ratio 4: the core
    // is 7600 square DBU, 43.6 by 174.3, so the block is wider than the core.
    let db = with_blocks(1, false);
    let params = InitParams {
        utilisation: 1.0,
        aspect_ratio: 4.0,
        macros: Some(MacroMode::Movable),
        ..params()
    };
    let (c, m) = code(plan(&db, &params));
    assert_eq!(c, "FLP0016");
    assert!(
        m.starts_with("block m0 (blk, 100 by 100 DBU) is larger than the core of "),
        "{m}"
    );
}

#[test]
fn fixed_blocks_that_do_not_fit_together_are_flp0016() {
    // Cells 1600 and three blocks 30000 at utilisation 1 and aspect ratio 1: a core of 180 by
    // 180. One block fits at x = 0, the second needs a shelf at y = 100 and ends at 200 > 180.
    let db = with_blocks(3, false);
    let params = InitParams {
        utilisation: 1.0,
        aspect_ratio: 1.0,
        macros: Some(MacroMode::Fixed),
        ..params()
    };
    let (c, m) = code(plan(&db, &params));
    assert_eq!(c, "FLP0016");
    assert!(m.starts_with("block m1 (blk, 100 by 100 DBU) does not fit, with the macros before it, in the core of 180 by 180 DBU"), "{m}");
}

#[test]
fn pads_are_still_flp0005_with_macros_set() {
    let db = design_with(
        unit(),
        vec![master("padc", MasterClass::Pad, p(10, 10))],
        "padc",
        1,
        0,
    );
    let (c, m) = code(plan(&db, &movable()));
    assert_eq!(c, "FLP0005");
    assert!(
        m.ends_with("1 such instances; remove them from the netlist"),
        "{m}"
    );
}

#[test]
fn estimated_blocks_give_a_note_with_their_masters() {
    let db = with_blocks(2, true);
    let plan = plan(&db, &movable()).unwrap();
    assert_eq!(plan.estimated_masters, ["blkx"]);
    assert_eq!(plan.notes.len(), 1);
    assert_eq!(plan.notes[0].code().as_str(), "FLP0017");
    assert_eq!(
        plan.notes[0].message,
        "2 macro instances are abstract estimated views (blkx); their area comes from a fitted model, not from a layout"
    );
}

#[test]
fn only_blocks_and_no_cells_is_allowed_with_macros() {
    let db = design(unit(), "blk", 1, 0);
    let plan = plan(&db, &movable()).unwrap();
    assert_eq!(plan.cell_area_dbu2, 0);
    assert_eq!(plan.macro_area_dbu2, 10_000);
}
