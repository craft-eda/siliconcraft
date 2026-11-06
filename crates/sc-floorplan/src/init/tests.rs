#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::{FootprintId, LibCellId};
use sc_db::library::{
    DelayKind, Direction, Footprint, Layer, LayerKind, Library, Master, MasterClass, Site,
    SiteClass, Symmetry,
};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PortDir};

use super::{InitParams, IoEdge, MacroMode, Plan, init};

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

fn layer(name: &str, kind: LayerKind, direction: Option<Direction>, pitch: i32) -> Layer {
    Layer {
        name: name.into(),
        kind,
        direction,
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

/// Site `unit` (10 by 10 DBU), layers `met1` (vertical, pitch 10), `met2` (horizontal, pitch
/// 10), both 4 DBU wide, `via1` (a cut layer), cells `c4` (40 by 10 DBU) and `blk` (a block).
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
            layer("met1", LayerKind::Routing, Some(Direction::Vertical), 10),
            layer("met2", LayerKind::Routing, Some(Direction::Horizontal), 10),
            layer("via1", LayerKind::Cut, None, 0),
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
        io_edge: Some(IoEdge::Die),
        io_min_spacing_tracks: Some(1),
        io_corner_keepout_um: Some(0.0),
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

/// A design on `lib` with `cells` instances of `c4` and `ports` input ports.
fn design_on(lib: Library, cells: usize, ports: usize) -> Db {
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

fn points(plan: &Plan) -> Vec<Point> {
    plan.io.iter().map(|i| i.at).collect()
}

#[test]
fn io_pins_take_slots_in_port_order() {
    // Core and die 40 by 80. met1 (vertical) serves bottom and top: x on 10, 20, 30 (the
    // shape of width 4 keeps 2 DBU from each end). met2 (horizontal) serves left and right: y
    // on 10 to 70. 20 slots; pin i of 8 takes slot floor((2i + 1) * 20 / 16): 1, 3, 6, 8, 11,
    // 13, 16, 18.
    let db = design(unit(), "c4", 4, 8);
    let plan = plan(&db, &params()).unwrap();
    let got: Vec<(u32, Point, u32)> = plan
        .io
        .iter()
        .map(|i| (i.port.raw(), i.at, i.layer.raw()))
        .collect();
    let want = [
        (0, p(20, 0), 0),
        (1, p(40, 10), 1),
        (2, p(40, 40), 1),
        (3, p(40, 60), 1),
        (4, p(20, 80), 0),
        (5, p(0, 70), 1),
        (6, p(0, 40), 1),
        (7, p(0, 20), 1),
    ];
    assert_eq!(got, want);
    assert_eq!(
        (
            plan.io_layer_bottom_top.raw(),
            plan.io_layer_left_right.raw()
        ),
        (0, 1)
    );
    // Each shape is a square of the layer width that reaches from the edge into the die.
    let shapes: Vec<Rect> = plan.io.iter().map(|i| i.shape).collect();
    assert_eq!(
        shapes[0],
        Rect {
            lo: p(-2, 0),
            hi: p(2, 4)
        }
    );
    assert_eq!(
        shapes[1],
        Rect {
            lo: p(-4, -2),
            hi: p(0, 2)
        }
    );
    assert_eq!(
        shapes[4],
        Rect {
            lo: p(-2, -4),
            hi: p(2, 0)
        }
    );
    assert_eq!(
        shapes[5],
        Rect {
            lo: p(0, -2),
            hi: p(4, 2)
        }
    );
    assert!(plan.notes.is_empty(), "every pin rule is given");
}

#[test]
fn each_edge_reads_the_pitch_and_offset_along_it() {
    // met1 (bottom and top) has pitch 10 and offset 0 along x, met2 (left and right) pitch 10
    // and offset 0 along y; the other axis of each is 20 and 5, and must not matter: the pins
    // are those of `io_pins_take_slots_in_port_order`.
    let mut lib = library(unit(), Vec::new());
    lib.layers[0].pitch = p(10, 20);
    lib.layers[0].offset = p(0, 5);
    lib.layers[1].pitch = p(20, 10);
    lib.layers[1].offset = p(5, 0);
    let db = design_on(lib, 4, 8);
    assert_eq!(
        points(&plan(&db, &params()).unwrap()),
        [
            p(20, 0),
            p(40, 10),
            p(40, 40),
            p(40, 60),
            p(20, 80),
            p(0, 70),
            p(0, 40),
            p(0, 20)
        ]
    );
}

#[test]
fn io_pins_go_on_the_die_edge_or_on_the_core_edge() {
    // Margin 20: core (20, 20) to (60, 100), die (0, 0) to (80, 120).
    let db = design(unit(), "c4", 4, 4);
    let die = InitParams {
        core_margin_um: 0.015,
        ..params()
    };
    // Die: 7 slots on x (10 to 70), 11 on y (10 to 110), 36 in all: slots 4, 13, 22, 31.
    let plan_die = plan(&db, &die).unwrap();
    assert_eq!(
        points(&plan_die),
        [p(50, 0), p(80, 70), p(30, 120), p(0, 50)]
    );
    // No io_edge is the die edge.
    let default = InitParams {
        io_edge: None,
        ..die.clone()
    };
    assert_eq!(points(&plan(&db, &default).unwrap()), points(&plan_die));
    // Core: 3 slots on x (30 to 50), 7 on y (30 to 90), 20 in all: slots 2, 7, 12, 17.
    let core = InitParams {
        io_edge: Some(IoEdge::Core),
        ..die
    };
    let plan_core = plan(&db, &core).unwrap();
    assert_eq!(
        points(&plan_core),
        [p(50, 20), p(60, 70), p(30, 100), p(20, 50)]
    );
}

/// `params()` with every pin rule left to its default, on a 400 by 400 core (4 cells of 1600
/// square DBU at utilisation 0.01 and aspect ratio 1).
fn defaults() -> InitParams {
    InitParams {
        utilisation: 0.01,
        aspect_ratio: 1.0,
        io_edge: None,
        io_min_spacing_tracks: None,
        io_corner_keepout_um: None,
        ..params()
    }
}

#[test]
fn the_pin_rule_defaults_are_two_tracks_and_15_tracks_of_keep_out() {
    // Two tracks: a step of 20 DBU. Keep-out 15 tracks = 150 DBU (below 1 micron), 8 slots of
    // 20 at each end: x from 180 to 220 on each edge, 3 slots. 12 ports take all of them.
    let db = design(unit(), "c4", 4, 12);
    let plan = plan(&db, &defaults()).unwrap();
    assert_eq!(plan.die.hi, p(400, 400));
    assert_eq!(
        points(&plan),
        [
            p(180, 0),
            p(200, 0),
            p(220, 0),
            p(400, 180),
            p(400, 200),
            p(400, 220),
            p(220, 400),
            p(200, 400),
            p(180, 400),
            p(0, 220),
            p(0, 200),
            p(0, 180),
        ]
    );
    let notes: Vec<(&str, &str)> = plan
        .notes
        .iter()
        .map(|n| (n.code().as_str(), n.message.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            (
                "FLP0045",
                "io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer"
            ),
            (
                "FLP0045",
                "io_min_spacing_tracks is not given: 2 tracks between I/O pins, the default of the reference pin placer"
            ),
            (
                "FLP0045",
                "io_corner_keepout_um is not given: 15 tracks, at most 1 micron, the default of the reference pin placer: 150 DBU on met1 (bottom and top), 150 DBU on met2 (left and right)"
            ),
        ]
    );
}

#[test]
fn the_default_keep_out_is_at_most_one_micron() {
    // Pitch 100 on met1: 15 tracks would be 1500 DBU; the cap is 1000 (1 micron).
    let mut lib = library(unit(), Vec::new());
    lib.layers[0].pitch = p(100, 100);
    let db = design_on(lib, 4, 0);
    let plan = plan(&db, &defaults()).unwrap();
    assert!(
        plan.notes[2]
            .message
            .ends_with(": 1000 DBU on met1 (bottom and top), 150 DBU on met2 (left and right)"),
        "{}",
        plan.notes[2].message
    );
}

#[test]
fn too_few_slots_is_flp0048() {
    let db = design(unit(), "c4", 4, 13);
    let (c, m) = code(plan(&db, &defaults()));
    assert_eq!(c, "FLP0048");
    assert_eq!(
        m,
        "13 ports need as many pin slots; the die edges hold 12 (bottom and top on met1: 3 each, left and right on met2: 3 each) at a spacing of 2 tracks and corner keep-outs of 150 and 150 DBU"
    );
}

#[test]
fn a_given_keep_out_applies_to_every_edge() {
    // 0.02 micron = 20 DBU at a step of 10: 2 slots off each end of every edge.
    let db = design(unit(), "c4", 4, 4);
    let keep = InitParams {
        io_corner_keepout_um: Some(0.02),
        ..params()
    };
    let plan = plan(&db, &keep).unwrap();
    // x: index 1 + 2 = 3 to 3 - 2 = 1, none; y: 1 + 2 = 3 to 7 - 2 = 5, 3 slots on each side.
    // 6 slots, 4 pins: slots 0, 2, 3, 5.
    assert_eq!(points(&plan), [p(40, 30), p(40, 50), p(0, 50), p(0, 30)]);
}

#[test]
fn a_horizontal_io_layer_serves_the_left_and_right_edges() {
    let mut lib = library(unit(), Vec::new());
    lib.layers[0].direction = Some(Direction::Horizontal);
    lib.layers[1].direction = Some(Direction::Vertical);
    let db = design_on(lib, 4, 8);
    let plan = plan(&db, &params()).unwrap();
    assert_eq!(
        (
            plan.io_layer_bottom_top.raw(),
            plan.io_layer_left_right.raw()
        ),
        (1, 0)
    );
    assert_eq!((plan.io[0].at, plan.io[0].layer.raw()), (p(20, 0), 1));
    assert_eq!((plan.io[1].at, plan.io[1].layer.raw()), (p(40, 10), 0));
}

#[test]
fn a_missing_layer_of_the_other_direction_is_flp0046() {
    let head = "io_layer {} serves one edge direction and the other takes the next routing layer above it; ";
    // met2 is the top routing layer.
    let db = design(unit(), "c4", 4, 0);
    let (c, m) = code(plan(
        &db,
        &InitParams {
            io_layer: "met2".into(),
            ..params()
        },
    ));
    assert_eq!(c, "FLP0046");
    assert_eq!(
        m,
        format!(
            "{}no routing layer is above met2",
            head.replace("{}", "met2")
        )
    );
    // A layer without a direction.
    let mut lib = library(unit(), Vec::new());
    lib.layers[0].direction = None;
    let (c, m) = code(plan(&design_on(lib, 4, 0), &params()));
    assert_eq!(c, "FLP0046");
    assert_eq!(
        m,
        format!(
            "{}met1 has the direction none, not horizontal or vertical",
            head.replace("{}", "met1")
        )
    );
    // Two vertical layers.
    let mut lib = library(unit(), Vec::new());
    lib.layers[1].direction = Some(Direction::Vertical);
    let (c, m) = code(plan(&design_on(lib, 4, 0), &params()));
    assert_eq!(c, "FLP0046");
    assert_eq!(
        m,
        format!(
            "{}the next routing layer met2 has the direction vertical, and met1 has vertical",
            head.replace("{}", "met1")
        )
    );
}

#[test]
fn a_layer_without_a_pitch_along_its_edges_is_flp0047() {
    let mut lib = library(unit(), Vec::new());
    lib.layers[0].pitch = p(0, 10);
    let (c, m) = code(plan(&design_on(lib, 4, 0), &params()));
    assert_eq!(c, "FLP0047");
    assert_eq!(
        m,
        "I/O pin layer met1 has the track pitch 0 DBU along x, the direction of its edges; pin slots need a pitch above 0"
    );
    let mut lib = library(unit(), Vec::new());
    lib.layers[1].pitch = p(10, 0);
    let (c, m) = code(plan(&design_on(lib, 4, 0), &params()));
    assert_eq!(c, "FLP0047");
    assert!(
        m.starts_with("I/O pin layer met2 has the track pitch 0 DBU along y"),
        "{m}"
    );
}

#[test]
fn colliding_pins_are_flp0011() {
    // Width 0 and no keep-out: the bottom edge has a slot at x = 40 and the right edge one at
    // y = 0, both (40, 0). 5 + 9 + 5 + 9 = 28 slots and 28 ports: port i takes slot i.
    let mut lib = library(unit(), Vec::new());
    lib.layers[0].width = 0;
    lib.layers[1].width = 0;
    let db = design_on(lib, 4, 28);
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0011");
    assert_eq!(
        m,
        "ports p4 and p5 both land on (40, 0), a corner of two edges; layers met1 and met2 with corner keep-outs of 0 and 0 DBU"
    );
}

#[test]
fn bad_pin_rules_are_flp0001() {
    let db = design(unit(), "c4", 4, 0);
    let (c, m) = code(plan(
        &db,
        &InitParams {
            io_min_spacing_tracks: Some(0),
            ..params()
        },
    ));
    assert_eq!(c, "FLP0001");
    assert_eq!(
        m,
        "parameter io_min_spacing_tracks is 0; it must be above 0"
    );
    for k in [-0.001, f64::NAN, f64::INFINITY] {
        let (c, m) = code(plan(
            &db,
            &InitParams {
                io_corner_keepout_um: Some(k),
                ..params()
            },
        ));
        assert_eq!(c, "FLP0001", "{k}");
        assert_eq!(
            m,
            format!("parameter io_corner_keepout_um is {k}; it must be a finite number, 0 or more")
        );
    }
    let (c, m) = code(plan(
        &db,
        &InitParams {
            io_corner_keepout_um: Some(1e10),
            ..params()
        },
    ));
    assert_eq!(c, "FLP0001");
    assert_eq!(
        m,
        "parameter io_corner_keepout_um is 10000000000; it must be at most the largest coordinate at 1000 DBU per micron"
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
        ..params()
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
