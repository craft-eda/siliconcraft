#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{FootprintId, LibCellId};
use craft_db::library::{
    DelayKind, Direction, Footprint, Layer, LayerKind, Library, Master, MasterClass, Site,
    SiteClass, Symmetry,
};
use craft_db::tracks::TrackPattern;
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PortDir, TrackDir};

use sc_pins::{PinBoundary, PinRequest};

use super::{InitParams, IoPins, MacroMode, Plan, init};
use crate::tracks::TrackRuleUm;

pub(super) fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

pub(super) fn site(name: &str, class: SiteClass) -> Site {
    site_sized(name, class, 10, 10)
}

pub(crate) fn site_sized(name: &str, class: SiteClass, width: i32, height: i32) -> Site {
    Site {
        name: name.into(),
        class,
        size: p(width, height),
        symmetry: Symmetry::default(),
    }
}

pub(crate) fn layer(
    name: &str,
    kind: LayerKind,
    direction: Option<Direction>,
    pitch: i32,
) -> Layer {
    Layer {
        masks: None,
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

pub(crate) fn master(name: &str, class: MasterClass, size: Point) -> Master {
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class,
        size,
        site: Some(craft_core::id::SiteId::new(0)),
        symmetry: Symmetry::default(),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins: Vec::new(),
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
    }
}

/// Site `unit` (10 by 10 DBU), layers `met1` (vertical, pitch 10), `met2` (horizontal, pitch
/// 10), both 4 DBU wide, `via1` (a cut layer), cells `c4` (40 by 10 DBU) and `blk` (a block).
pub(crate) fn library(sites: Vec<Site>, extra: Vec<Master>) -> Library {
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
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
        name: "built".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 1,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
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
    libset_of(library(sites, extra))
}

pub(crate) fn libset_of(library: Library) -> LibSet {
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "built.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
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
pub(super) fn design_with(
    sites: Vec<Site>,
    extra: Vec<Master>,
    master: &str,
    cells: usize,
    ports: usize,
) -> Db {
    design_of(libset(sites, extra), master, cells, ports)
}

/// A design with the library set `libs`, as [`design`].
pub(crate) fn design_of(libs: LibSet, master: &str, cells: usize, ports: usize) -> Db {
    let mut db = Db::new();
    let cell = libs.cell(master).unwrap();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    for i in 0..cells {
        t.add_inst(
            craft_db::ROOT_SCOPE,
            &format!("u{i}"),
            top,
            MasterRef::LibCell(cell),
        )
        .unwrap();
    }
    for i in 0..ports {
        t.add_port(top, &format!("p{i}"), None, PortDir::Input)
            .unwrap();
    }
    let _ = t.commit("design");
    db
}

pub(crate) fn unit() -> Vec<Site> {
    vec![site("unit", SiteClass::Core)]
}

pub(crate) fn params() -> InitParams {
    InitParams {
        die_um: None,
        core_um: None,
        utilisation: Some(0.5),
        aspect_ratio: Some(2.0),
        core_margin_um: Some(0.0),
        site: None,
        pins: PinRequest {
            horizontal: vec!["met2".into()],
            vertical: vec!["met1".into()],
            boundary: Some(PinBoundary::Die),
            min_spacing_tracks: Some(1),
            corner_keepout_um: Some(0.0),
        },
        io_pins: IoPins::Even,
        macros: None,
        tracks: Some(vec![lef_rule("met1"), lef_rule("met2")]),
    }
}

/// The rule of a test layer as its LEF gives it: offset 0 (one pitch), pitch 10 DBU.
pub(crate) fn lef_rule(layer: &str) -> TrackRuleUm {
    TrackRuleUm {
        layer: layer.into(),
        x_offset_um: 0.0,
        x_pitch_um: 0.01,
        y_offset_um: 0.0,
        y_pitch_um: 0.01,
        x_mask: None,
        x_same_mask: false,
        y_mask: None,
        y_same_mask: false,
    }
}

pub(crate) fn plan(db: &Db, p: &InitParams) -> Result<Plan, craft_api::diag::Diagnostic> {
    init(&db.snapshot(), p)
}

pub(super) fn code(r: Result<Plan, craft_api::diag::Diagnostic>) -> (String, String) {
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
        die_um: None,
        core_um: None,
        aspect_ratio: Some(1.0),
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
        die_um: None,
        core_um: None,
        core_margin_um: Some(0.015),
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
pub(crate) fn design_on(lib: Library, cells: usize, ports: usize) -> Db {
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
        t.add_inst(
            craft_db::ROOT_SCOPE,
            &format!("u{i}"),
            top,
            MasterRef::LibCell(cell),
        )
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
        die_um: None,
        core_um: None,
        core_margin_um: Some(0.015),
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
        die_um: None,
        core_um: None,
        pins: PinRequest {
            boundary: None,
            ..die.pins.clone()
        },
        ..die.clone()
    };
    assert_eq!(points(&plan(&db, &default).unwrap()), points(&plan_die));
    // Core: 3 slots on x (30 to 50), 7 on y (30 to 90), 20 in all: slots 2, 7, 12, 17.
    let core = InitParams {
        die_um: None,
        core_um: None,
        pins: PinRequest {
            boundary: Some(PinBoundary::Core),
            ..die.pins.clone()
        },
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
        die_um: None,
        core_um: None,
        utilisation: Some(0.01),
        aspect_ratio: Some(1.0),
        pins: PinRequest {
            boundary: None,
            min_spacing_tracks: None,
            corner_keepout_um: None,
            ..params().pins
        },
        ..params()
    }
}

#[test]
fn the_pin_rule_defaults_are_two_tracks_and_15_tracks_of_keep_out() {
    // Two tracks: a step of 20 DBU from the first track at 10 (offset 0 is one pitch). Keep-out
    // 15 tracks = 150 DBU (below 1 micron), 8 slots of 20 at each end: 170 to 230 on each edge
    // (the last track is 390), 4 slots. 12 ports take slots floor((2i + 1) * 16 / 24).
    let db = design(unit(), "c4", 4, 12);
    let plan = plan(&db, &defaults()).unwrap();
    assert_eq!(plan.die.hi, p(400, 400));
    assert_eq!(
        points(&plan),
        [
            p(170, 0),
            p(210, 0),
            p(230, 0),
            p(400, 170),
            p(400, 210),
            p(400, 230),
            p(230, 400),
            p(190, 400),
            p(170, 400),
            p(0, 230),
            p(0, 190),
            p(0, 170),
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
                "PIN0001",
                "io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer"
            ),
            (
                "PIN0001",
                "io_min_spacing_tracks is not given: 2 tracks between I/O pins, the default of the reference pin placer"
            ),
            (
                "PIN0001",
                "io_corner_keepout_um is not given: 15 tracks, at most 1 micron, the default of the reference pin placer: 150 DBU on met1 (bottom and top), 150 DBU on met2 (left and right)"
            ),
        ]
    );
}

#[test]
fn too_few_slots_is_pin0004() {
    let db = design(unit(), "c4", 4, 17);
    let (c, m) = code(plan(&db, &defaults()));
    assert_eq!(c, "PIN0004");
    assert_eq!(
        m,
        "17 ports need as many pin slots; the die edges hold 16, 1 short: bottom and top 4 each (met1: 4), left and right 4 each (met2: 4); spacing 2 tracks; corner keep-out 150 DBU on met1, 150 DBU on met2. Add layers to io_layers_horizontal or io_layers_vertical, make the die larger (a lower utilisation or another aspect ratio), or lower io_min_spacing_tracks or io_corner_keepout_um"
    );
}

#[test]
fn a_given_keep_out_applies_to_every_edge() {
    // 0.02 micron = 20 DBU at a step of 10: 2 slots off each end of every edge.
    let db = design(unit(), "c4", 4, 4);
    let keep = InitParams {
        die_um: None,
        core_um: None,
        pins: PinRequest {
            corner_keepout_um: Some(0.02),
            ..params().pins
        },
        ..params()
    };
    let plan = plan(&db, &keep).unwrap();
    // x: index 1 + 2 = 3 to 3 - 2 = 1, none; y: 1 + 2 = 3 to 7 - 2 = 5, 3 slots on each side.
    // 6 slots, 4 pins: slots 0, 2, 3, 5.
    assert_eq!(points(&plan), [p(40, 30), p(40, 50), p(0, 50), p(0, 30)]);
}

#[test]
fn the_layer_lists_choose_the_layers_of_the_edges() {
    let mut lib = library(unit(), Vec::new());
    lib.layers[0].direction = Some(Direction::Horizontal);
    lib.layers[1].direction = Some(Direction::Vertical);
    let db = design_on(lib, 4, 8);
    let swapped = InitParams {
        die_um: None,
        core_um: None,
        pins: PinRequest {
            horizontal: vec!["met1".into()],
            vertical: vec!["met2".into()],
            ..params().pins
        },
        ..params()
    };
    let plan = plan(&db, &swapped).unwrap();
    assert_eq!((plan.io[0].at, plan.io[0].layer.raw()), (p(20, 0), 1));
    assert_eq!((plan.io[1].at, plan.io[1].layer.raw()), (p(40, 10), 0));
}

#[test]
fn pins_of_two_layers_may_share_a_corner_point() {
    // Width 0 and no keep-out: the tracks start one pitch in (offset 0) and reach the far edges,
    // x 10 to 40 on met1 and y 10 to 80 on met2. The right edge (met2) ends at y = 80 and the
    // top edge (met1) starts at x = 40, both (40, 80). 4 + 8 + 4 + 8 = 24 slots and 24 ports:
    // port i takes slot i, so ports 11 and 12 share the point on two layers, which is allowed.
    let mut lib = library(unit(), Vec::new());
    lib.layers[0].width = 0;
    lib.layers[1].width = 0;
    let db = design_on(lib, 4, 24);
    let plan = plan(&db, &params()).unwrap();
    let at = |i: usize| (plan.io[i].at, plan.io[i].layer.raw());
    assert_eq!((at(11), at(12)), ((p(40, 80), 1), (p(40, 80), 0)));
}

#[test]
fn bad_utilisation_is_flp0001() {
    let db = design(unit(), "c4", 4, 0);
    for u in [0.0, -0.5, 1.5, f64::NAN, f64::INFINITY] {
        let (c, m) = code(plan(
            &db,
            &InitParams {
                die_um: None,
                core_um: None,
                utilisation: Some(u),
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
            die_um: None,
            core_um: None,
            utilisation: Some(1.0),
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
                die_um: None,
                core_um: None,
                aspect_ratio: Some(a),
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
                die_um: None,
                core_um: None,
                core_margin_um: Some(g),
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
        die_um: None,
        core_um: None,
        site: Some("b".into()),
        ..params()
    };
    assert_eq!(plan(&db, &named).unwrap().rows[0].site, "b");
    for bad in ["pad", "zz"] {
        let (c, m) = code(plan(
            &db,
            &InitParams {
                die_um: None,
                core_um: None,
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
    let port = craft_core::id::PortId::new(0);
    t.add_io_pin(port).unwrap();
    let _ = t.commit("pin");
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0004");
    assert!(m.contains("I/O pins: 1"), "{m}");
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
fn module_instance_is_flp0006() {
    let mut db = design(unit(), "c4", 4, 0);
    let mut t = db.begin();
    let sub = t.add_module("sub");
    let top = t.design().top.unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "h", top, MasterRef::Module(sub))
        .unwrap();
    let _ = t.commit("sub");
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0006");
    assert_eq!(
        m,
        "instance h is an instance of a module; 1 such instances; flatten the design first"
    );
}

#[test]
fn a_block_instance_is_flp0018_and_not_flp0006() {
    let mut db = design(unit(), "c4", 4, 0);
    let mut t = db.begin();
    let sub = t.add_module("sub");
    let top = t.design().top.unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "h", top, MasterRef::Module(sub))
        .unwrap();
    craft_db::set_block(&mut t, "sub").unwrap();
    let _ = t.commit("sub");
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0018");
    assert_eq!(
        m,
        "instance h (module sub, a block) is of a block definition and has no block master; 1 such instances; give the module a library block master"
    );
    // Without the marker the module is expanded, and the plan is made.
    let mut t = db.begin();
    craft_db::clear_blocks(&mut t).unwrap();
    let _ = t.commit("clear");
    let mut t = db.begin();
    let flat = craft_db::flatten(&mut t).unwrap();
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
            die_um: None,
            core_um: None,
            utilisation: Some(1e-18),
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
///
/// The routing layers have pitch 1 and width 0, so the tracks fit the two rows.
fn wide(t: i32) -> (Db, InitParams) {
    let w = master("wide", MasterClass::Core, p(t, 1));
    let mut lib = library(vec![site_sized("unit1", SiteClass::Core, 1, 1)], vec![w]);
    for l in &mut lib.layers {
        l.pitch = p(1, 1);
        l.width = 0;
    }
    let db = design_of(libset_of(lib), "wide", 1, 0);
    let half = f64::from(t) - 0.5;
    let params = InitParams {
        die_um: None,
        core_um: None,
        utilisation: Some(1.0),
        aspect_ratio: Some(f64::from(t) / (half * half)),
        core_margin_um: Some(0.0),
        site: None,
        tracks: None,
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
            die_um: None,
            core_um: None,
            core_margin_um: Some(0.001),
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
        die_um: None,
        core_um: None,
        core_margin_um: Some(0.001),
        ..params
    };
    let (c, _) = code(plan(&db, &with));
    assert_eq!(c, "FLP0008");
    // Without the margin the same design fits.
    let ok = plan(
        &db,
        &InitParams {
            die_um: None,
            core_um: None,
            core_margin_um: Some(0.0),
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
            die_um: None,
            core_um: None,
            core_margin_um: Some(0.001),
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
            die_um: None,
            core_um: None,
            core_margin_um: Some(0.0105),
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
            die_um: None,
            core_um: None,
            core_margin_um: Some(1e9),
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
            die_um: None,
            core_um: None,
            aspect_ratio: Some(1e12),
            utilisation: Some(1.0),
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
        t.add_inst(
            craft_db::ROOT_SCOPE,
            &format!("m{i}"),
            top,
            MasterRef::LibCell(blk),
        )
        .unwrap();
    }
    let _ = t.commit("blocks");
    db
}

pub(super) fn movable() -> InitParams {
    InitParams {
        die_um: None,
        core_um: None,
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
        die_um: None,
        core_um: None,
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
        die_um: None,
        core_um: None,
        utilisation: Some(1.0),
        aspect_ratio: Some(4.0),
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
        die_um: None,
        core_um: None,
        utilisation: Some(1.0),
        aspect_ratio: Some(1.0),
        macros: Some(MacroMode::Fixed),
        ..params()
    };
    let (c, m) = code(plan(&db, &params));
    assert_eq!(c, "FLP0016");
    assert!(m.starts_with("block m1 (blk, 100 by 100 DBU) does not fit, with the macros before it, in the core of 180 by 180 DBU"), "{m}");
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

#[test]
fn an_edge_spreads_its_pins_over_every_layer_of_its_list() {
    // met3 (vertical, pitch 10 from 5) joins met1 on the bottom and top edges: x on 5 (met3),
    // 10, 15 (met3), 20, 25 (met3), 30, 35 (met3); left and right keep met2 (y 10 to 70). 28
    // slots; 7 ports take slots 2, 6, 10, 14, 18, 22, 26.
    let mut lib = library(unit(), Vec::new());
    let mut met3 = layer("met3", LayerKind::Routing, Some(Direction::Vertical), 10);
    met3.offset = p(5, 5);
    lib.layers.push(met3);
    let db = design_on(lib, 4, 7);
    let two = InitParams {
        die_um: None,
        core_um: None,
        pins: PinRequest {
            vertical: vec!["met1".into(), "met3".into()],
            ..params().pins
        },
        tracks: Some(vec![
            lef_rule("met1"),
            lef_rule("met2"),
            TrackRuleUm {
                x_offset_um: 0.005,
                y_offset_um: 0.005,
                ..lef_rule("met3")
            },
        ]),
        ..params()
    };
    let plan = plan(&db, &two).unwrap();
    let got: Vec<(Point, u32)> = plan.io.iter().map(|i| (i.at, i.layer.raw())).collect();
    assert_eq!(
        got,
        [
            (p(15, 0), 3),
            (p(35, 0), 3),
            (p(40, 40), 1),
            (p(35, 80), 3),
            (p(15, 80), 3),
            (p(0, 60), 1),
            (p(0, 20), 1),
        ]
    );
}

#[test]
fn the_plan_has_the_tracks_of_the_rules_and_the_pins_sit_on_them() {
    // Core and die 40 by 80. met1 vertical tracks from 5 every 10 (5 to 35), met2 horizontal
    // tracks from 10. The bottom pins take x on 5 to 35, no longer 10 to 30.
    let db = design(unit(), "c4", 4, 2);
    let shifted = InitParams {
        die_um: None,
        core_um: None,
        tracks: Some(vec![
            TrackRuleUm {
                x_offset_um: 0.005,
                ..lef_rule("met1")
            },
            lef_rule("met2"),
        ]),
        ..params()
    };
    let plan = plan(&db, &shifted).unwrap();
    let got: Vec<(u32, TrackDir, TrackPattern)> = plan
        .tracks
        .iter()
        .map(|t| (t.layer.raw(), t.dir, t.pattern))
        .collect();
    let pat = |start, count, step| TrackPattern {
        start,
        count,
        step,
        mask: None,
    };
    assert_eq!(
        got,
        [
            (0, TrackDir::X, pat(5, 4, 10)),
            (0, TrackDir::Y, pat(10, 7, 10)),
            (1, TrackDir::X, pat(10, 3, 10)),
            (1, TrackDir::Y, pat(10, 7, 10)),
        ]
    );
    // Slots: bottom 5 to 35 (4), right 10 to 70 (7): 22; two pins take slots 5 and 16.
    assert_eq!(points(&plan), [p(40, 20), p(0, 60)]);
    assert!(plan.notes.is_empty(), "every rule is given");
}

#[test]
fn without_rules_every_routing_layer_takes_its_lef_tracks_with_a_note() {
    let db = design(unit(), "c4", 4, 0);
    let plan = plan(
        &db,
        &InitParams {
            die_um: None,
            core_um: None,
            tracks: None,
            ..params()
        },
    )
    .unwrap();
    assert_eq!(plan.tracks.len(), 4);
    let codes: Vec<&str> = plan.notes.iter().map(|n| n.code().as_str()).collect();
    assert_eq!(codes, ["FLP0045"]);
}

#[test]
fn a_bad_track_rule_fails_before_the_instances_are_read() {
    // The design has a block and no `macros` (FLP0005), but the rule is checked first.
    let db = design(unit(), "blk", 1, 0);
    let (c, _) = code(plan(
        &db,
        &InitParams {
            die_um: None,
            core_um: None,
            tracks: Some(Vec::new()),
            ..params()
        },
    ));
    assert_eq!(c, "FLP0047");
}
