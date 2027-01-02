//! Tests of the power grid steps and the tap cells, on a small hand-made technology.
//!
//! Layers `m1` (routing), `v1` (cut), `m2` (routing), `v2` (cut), `m3` (routing); generate via
//! rules `V12` and `V23`. Site `core` is 100 by 1000 DBU. The cell `c` (200 wide) has the rail
//! pins `VDD` (y 900 to 1100) and `VSS` (y -100 to 100) on `m1` across its width and a bulk pin
//! `VB` without shapes. Four rows of 50 sites, `N` and `FS` from y = 0, give a core of 5000 by
//! 4000: rails `VSS` at y 0, 2000, 4000 and `VDD` at 1000, 3000.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "test code"
)]

use std::sync::Arc;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{FootprintId, LayerId, LibCellId, SegId, SiteId};
use craft_core::names::NameLookup;
use craft_db::library::{
    DelayKind, Direction, Footprint, Layer, LayerKind, Library, Master, MasterClass, MasterPin,
    PinDirection, PinThresholds, PinUse, RouteRules, Shape, Site, SiteClass, Symmetry, ViaRule,
    ViaRuleLayer,
};
use craft_db::{
    BlockageKind, Db, LibSet, LoadedLib, MasterRef, PlaceStatus, RouteKind, RouteShape,
    RouteStatus, Via, ViaRef,
};

use super::build::{BuildPlan, DefRef, build};
use super::check::check;
use super::data::{Axis, PatternKind, PdnData, Supply, SupplyUse};
use super::plan::{
    ConnectParams, PatternParams, PatternSpec, StrategyParams, ViaArrayParams, ViaRuleParams, plan,
};
use super::remove::{ShapeUse, remove};
use super::supply::supply_nets;
use crate::tap::{TapCover, TapParams, tapcells};

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(p(x0, y0), p(x1, y1))
}

fn layer(name: &str, kind: LayerKind) -> Layer {
    Layer {
        masks: None,
        name: name.into(),
        kind,
        direction: Some(Direction::Horizontal),
        pitch: p(0, 0),
        offset: p(0, 0),
        width: 100,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    }
}

fn pin(name: &str, use_: PinUse, shapes: Vec<Shape>) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction: PinDirection::Inout,
        use_,
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function: None,
        three_state: None,
        shapes,
        thresholds: PinThresholds::default(),
        pad: None,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    }
}

fn m1(rect: Rect) -> Shape {
    Shape {
        mask: None,
        layer: LayerId::new(0),
        rect,
    }
}

fn master(name: &str, class: MasterClass, width: i32) -> Master {
    let mut pins = vec![
        pin("VB", PinUse::Power, Vec::new()),
        pin("VDD", PinUse::Power, vec![m1(r(0, 900, width, 1100))]),
        pin("VSS", PinUse::Ground, vec![m1(r(0, -100, width, 100))]),
    ];
    pins.sort_by(|a, b| a.name.cmp(&b.name));
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class,
        size: p(width, 1000),
        site: Some(SiteId::new(0)),
        symmetry: Symmetry {
            x: true,
            y: true,
            r90: false,
        },
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins,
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

fn rule(name: &str, bottom: u32, cut: u32, top: u32) -> ViaRule {
    let routing = |l: u32, enc: (i32, i32)| ViaRuleLayer {
        layer: LayerId::new(l),
        direction: None,
        width: None,
        enclosure: Some(enc),
        rect: None,
        spacing: None,
        r_kohm: None,
    };
    ViaRule {
        name: name.into(),
        generate: true,
        default: false,
        layers: vec![
            routing(bottom, (20, 10)),
            routing(top, (10, 20)),
            ViaRuleLayer {
                layer: LayerId::new(cut),
                direction: None,
                width: None,
                enclosure: None,
                rect: Some(r(-25, -25, 25, 25)),
                spacing: Some(p(100, 100)),
                r_kohm: None,
            },
        ],
        vias: Vec::new(),
    }
}

fn libset(extra: Vec<Master>) -> LibSet {
    libset_rules(extra, vec![rule("V12", 0, 1, 2), rule("V23", 2, 3, 4)])
}

fn libset_rules(extra: Vec<Master>, via_rules: Vec<ViaRule>) -> LibSet {
    libset_full(extra, via_rules, Vec::new())
}

/// As `libset_rules`, with the rules of the layers (one entry per layer, or none).
fn libset_full(
    extra: Vec<Master>,
    via_rules: Vec<ViaRule>,
    layers: Vec<craft_db::library::LayerRules>,
) -> LibSet {
    libset_grid(extra, via_rules, layers, 1)
}

/// As `libset_full`, with a manufacturing grid.
fn libset_grid(
    extra: Vec<Master>,
    via_rules: Vec<ViaRule>,
    layers: Vec<craft_db::library::LayerRules>,
    grid: i32,
) -> LibSet {
    let mut masters = vec![
        master("c", MasterClass::Core, 200),
        master("tap", MasterClass::CoreWelltap, 100),
        master("cap", MasterClass::CoreSpacer, 200),
        master("blk", MasterClass::Block, 1000),
    ];
    masters.extend(extra);
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let lib = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: RouteRules {
            vias: Vec::new(),
            via_rules,
            layers,
            ..Default::default()
        },
        name: "t".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: grid,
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
            layer("m1", LayerKind::Routing),
            layer("v1", LayerKind::Cut),
            layer("m2", LayerKind::Routing),
            layer("v2", LayerKind::Cut),
            layer("m3", LayerKind::Routing),
        ],
        sites: vec![Site {
            name: "core".into(),
            class: SiteClass::Core,
            size: p(100, 1000),
            symmetry: Symmetry::default(),
        }],
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "t.sclib".into(),
            digest: [0; 32],
            library: Arc::new(lib),
        }],
    )
    .unwrap()
}

/// The library, a top module with `cells` instances of `c` placed in row 0 from x = 0 every
/// 400, and four rows.
fn design(cells: usize) -> Db {
    design_on(cells, libset(Vec::new()))
}

fn design_on(cells: usize, libs: LibSet) -> Db {
    let mut db = Db::new();
    let c = libs.cell("c").unwrap();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    for i in 0..cells {
        let u = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("u{i}"),
                top,
                MasterRef::LibCell(c),
            )
            .unwrap();
        let x = i32::try_from(i).unwrap() * 400;
        t.place(u, p(x, 0), Orient::N, PlaceStatus::Placed).unwrap();
    }
    for k in 0..4 {
        let o = if k % 2 == 0 { Orient::N } else { Orient::FS };
        t.add_row(
            &format!("ROW_{k}"),
            "core",
            p(0, k * 1000),
            o,
            50,
            p(100, 0),
        );
    }
    let _ = t.commit("design");
    db
}

fn supplies() -> Vec<Supply> {
    vec![
        Supply {
            net: "VDD".into(),
            use_: SupplyUse::Power,
            pins: vec!["VDD".into(), "VB".into()],
        },
        Supply {
            net: "VSS".into(),
            use_: SupplyUse::Ground,
            pins: vec!["VSS".into()],
        },
    ]
}

fn apply_supply(db: &mut Db, nets: &[Supply]) {
    let plan = supply_nets(&db.snapshot(), nets).unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    for n in &plan.add_nets {
        t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap();
    }
    t.set_extension(Arc::new(plan.data)).unwrap();
    let _ = t.commit("supply");
}

fn rails_pattern() -> PatternParams {
    PatternParams {
        name: "rails".into(),
        spec: PatternSpec::Rails {
            layer: None,
            pin_layer: None,
        },
    }
}

fn straps_pattern(name: &str, layer: &str, axis: Axis) -> PatternParams {
    PatternParams {
        name: name.into(),
        spec: PatternSpec::Straps {
            layer: layer.into(),
            axis,
            width_um: 0.1,
            spacing_um: 0.4,
            pitch_um: 2.0,
            offset_um: 0.5,
        },
    }
}

fn strategy(name: &str, pattern: &str) -> StrategyParams {
    StrategyParams {
        name: name.into(),
        pattern: pattern.into(),
        nets: None,
        region_um: None,
        via_rules: Vec::new(),
        blockages_um: Vec::new(),
    }
}

fn apply_plan(db: &mut Db, pats: &[PatternParams], strats: &[StrategyParams]) {
    let data = plan(&db.snapshot(), pats, strats, &[], &[]).unwrap();
    let mut t = db.begin();
    t.set_extension(Arc::new(data)).unwrap();
    let _ = t.commit("plan");
}

fn apply_build(db: &mut Db, plan: &BuildPlan) {
    let mut t = db.begin();
    let mut ids = Vec::new();
    for d in &plan.new_defs {
        ids.push(
            t.add_via_def(
                &d.name,
                d.bottom,
                d.cut,
                d.top,
                d.rects
                    .iter()
                    .map(|&(l, r)| craft_db::library::Shape::unmasked(l, r))
                    .collect(),
                d.params.as_ref(),
            )
            .unwrap(),
        );
    }
    for s in &plan.segs {
        t.add_seg(*s).unwrap();
    }
    for v in &plan.vias {
        let def = match v.def {
            DefRef::Existing(id) => id,
            DefRef::New(i) => ids[i],
        };
        t.add_via(Via {
            mask: craft_core::mask::ViaMask::NONE,
            net: v.net,
            via: ViaRef::Design(def),
            at: v.at,
            orient: Orient::N,
            kind: RouteKind::Special,
            status: RouteStatus::Fixed,
            shape: v.shape,
        })
        .unwrap();
    }
    t.set_extension(Arc::new(plan.data.clone())).unwrap();
    let _ = t.commit("pdn");
}

/// A design with the supply nets and the plan: rails, and vertical straps on `m2`.
fn planned(cells: usize) -> Db {
    let mut db = design(cells);
    apply_supply(&mut db, &supplies());
    apply_plan(
        &mut db,
        &[rails_pattern(), straps_pattern("v", "m2", Axis::Vertical)],
        &[strategy("rails", "rails"), strategy("straps", "v")],
    );
    db
}

fn built(cells: usize) -> Db {
    let mut db = planned(cells);
    let b = build(&db.snapshot(), &[]).unwrap();
    apply_build(&mut db, &b);
    db
}

fn code(d: &craft_api::diag::Diagnostic) -> &str {
    d.code().as_str()
}

/// The live special segments: (net name, layer, a, b, width, shape).
fn segs(db: &Db) -> Vec<(String, u32, Point, Point, i32, RouteShape)> {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.segs.len())
        .filter(|&i| *d.segs.alive.get(i))
        .map(|i| {
            let s = d.segs.row(SegId::new(i));
            (
                d.net_name(s.net).into_owned(),
                s.layer.raw(),
                s.a,
                s.b,
                s.width,
                s.shape,
            )
        })
        .collect()
}

/// The live vias: (net name, at, bottom, top).
fn vias(db: &Db) -> Vec<(String, Point, u32, u32)> {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.vias.len())
        .filter(|&i| *d.vias.alive.get(i))
        .map(|i| {
            let v = d.vias.row(craft_core::id::ViaId::new(i));
            let ViaRef::Design(def) = v.via else { panic!() };
            (
                d.net_name(v.net).into_owned(),
                v.at,
                d.via_defs.bottom.get(def.raw()).raw(),
                d.via_defs.top.get(def.raw()).raw(),
            )
        })
        .collect()
}

#[test]
fn supply_nets_adds_the_nets_and_warns_of_unmatched_pins() {
    let mut db = design(2);
    let only_vdd = vec![supplies()[0].clone()];
    let plan = supply_nets(&db.snapshot(), &only_vdd).unwrap();
    assert_eq!(plan.add_nets, ["VDD"]);
    // Two cells: VB and VDD match, VSS does not.
    assert_eq!((plan.connected, plan.unconnected), (4, 2));
    let w = plan.warning.unwrap();
    assert_eq!(code(&w), "FLP0020");
    assert!(w.message.contains("u0/VSS, u1/VSS"), "{}", w.message);
    apply_supply(&mut db, &supplies());
    let again = supply_nets(&db.snapshot(), &supplies()).unwrap();
    assert!(again.add_nets.is_empty());
    assert_eq!((again.connected, again.unconnected), (6, 0));
    assert!(again.warning.is_none());
}

#[test]
fn supply_nets_refuses_bad_declarations() {
    let db = design(1);
    let snap = db.snapshot();
    let e = supply_nets(&snap, &[]).unwrap_err();
    assert_eq!(
        (code(&e), e.message.as_str()),
        ("FLP0019", "the list of supply nets is empty")
    );
    let mut twice = supplies();
    twice[1].net = "VDD".into();
    let e = supply_nets(&snap, &twice).unwrap_err();
    assert!(
        code(&e) == "FLP0019" && e.message.contains("declared twice"),
        "{}",
        e.message
    );
    let mut no_pins = supplies();
    no_pins[0].pins.clear();
    let e = supply_nets(&snap, &no_pins).unwrap_err();
    assert!(code(&e) == "FLP0019" && e.message.contains("no pin pattern"));
    // A ground net that takes the power pins.
    let mut wrong = supplies();
    wrong[0].use_ = SupplyUse::Ground;
    let e = supply_nets(&snap, &wrong).unwrap_err();
    assert_eq!(code(&e), "FLP0021");
    assert!(
        e.message
            .contains("matches pin `VB` of master `c`, which is a power pin"),
        "{}",
        e.message
    );
}

#[test]
fn plan_checks_its_rules() {
    let db = design(1);
    let e = plan(
        &db.snapshot(),
        &[rails_pattern()],
        &[strategy("r", "rails")],
        &[],
        &[],
    )
    .unwrap_err();
    assert_eq!(code(&e), "FLP0023");
    let db = planned(1);
    let snap = db.snapshot();
    let bad = |pats: &[PatternParams], strats: &[StrategyParams], what: &str| {
        let e = plan(&snap, pats, strats, &[], &[]).unwrap_err();
        assert_eq!(code(&e), "FLP0022", "{}", e.message);
        assert!(
            e.message.contains(what),
            "{} does not contain {what}",
            e.message
        );
    };
    let mut odd = straps_pattern("v", "m2", Axis::Vertical);
    if let PatternSpec::Straps { width_um, .. } = &mut odd.spec {
        *width_um = 0.101;
    }
    bad(&[odd], &[strategy("s", "v")], "is odd");
    bad(
        &[straps_pattern("v", "v1", Axis::Vertical)],
        &[strategy("s", "v")],
        "not a routing layer",
    );
    bad(
        &[rails_pattern()],
        &[strategy("s", "nope")],
        "unknown pattern",
    );
    let mut wide = straps_pattern("v", "m2", Axis::Vertical);
    if let PatternSpec::Straps { pitch_um, .. } = &mut wide.spec {
        *pitch_um = 0.5;
    }
    bad(&[wide], &[strategy("s", "v")], "more than the pitch");
    let mut s = strategy("s", "rails");
    s.nets = Some(vec!["VIO".into()]);
    bad(&[rails_pattern()], &[s], "not a supply net");
    let mut s = strategy("s", "rails");
    s.via_rules = vec![ViaRuleParams {
        bottom: "m1".into(),
        top: "m2".into(),
        rule: "V23".into(),
    }];
    bad(&[rails_pattern()], &[s], "not a generate via rule");
    let mut s = strategy("s", "rails");
    s.region_um = Some([1.0, 1.0, 1.0, 2.0]);
    bad(&[rails_pattern()], &[s], "region is empty");
}

#[test]
fn a_rail_per_row_at_the_cell_pins() {
    let mut db = planned(1);
    let b = build(&db.snapshot(), &["rails".into()]).unwrap();
    apply_build(&mut db, &b);
    let mut rails: Vec<_> = segs(&db)
        .into_iter()
        .map(|(n, l, a, b, w, s)| (a.y, n, l, a.x, b.x, w, s))
        .collect();
    rails.sort_by_key(|t| (t.0, t.1.clone(), t.3));
    let want: Vec<_> = [
        (0, "VSS"),
        (1000, "VDD"),
        (2000, "VSS"),
        (3000, "VDD"),
        (4000, "VSS"),
    ]
    .into_iter()
    .map(|(y, n)| (y, n.to_owned(), 0, 0, 5000, 200, RouteShape::FollowPin))
    .collect();
    assert_eq!(rails, want);
    assert!(vias(&db).is_empty());
}

#[test]
fn straps_follow_pitch_offset_and_net_order() {
    let db = built(1);
    let mut straps: Vec<_> = segs(&db)
        .into_iter()
        .filter(|s| s.1 == 2)
        .map(|(n, _, a, b, w, s)| (a.x, n, a.y, b.y, w, s))
        .collect();
    straps.sort_by_key(|t| (t.0, t.1.clone(), t.2));
    // Offset 500 and pitch 2000: VDD at 500, 2500, 4500; VSS 500 further (width 100 plus
    // spacing 400) at 1000, 3000; the VSS strap at 5000 would leave the core. The straps run
    // over the rails on the core edges, from y -100 to 4100.
    let want: Vec<_> = [
        (500, "VDD"),
        (1000, "VSS"),
        (2500, "VDD"),
        (3000, "VSS"),
        (4500, "VDD"),
    ]
    .into_iter()
    .map(|(x, n)| (x, n.to_owned(), -100, 4100, 100, RouteShape::Stripe))
    .collect();
    assert_eq!(straps, want);
    // Building again is refused.
    let e = build(&db.snapshot(), &["straps".into()]).unwrap_err();
    assert_eq!(
        (code(&e), e.message.as_str()),
        ("FLP0025", "strategy `straps` is built already")
    );
    let e = build(&db.snapshot(), &[]).unwrap_err();
    assert_eq!(code(&e), "FLP0025");
}

#[test]
fn vias_at_crossings_of_one_net_only() {
    let db = built(1);
    let v = vias(&db);
    // VDD: 3 straps by 2 rails; VSS: 2 straps by 3 rails.
    assert_eq!(v.len(), 12);
    for (net, at, b, t) in &v {
        assert_eq!((*b, *t), (0, 2));
        let x_vdd = [500, 2500, 4500].contains(&at.x);
        let y_vdd = [1000, 3000].contains(&at.y);
        assert_eq!(x_vdd, net == "VDD", "{net} at {at:?}");
        assert_eq!(y_vdd, net == "VDD", "{net} at {at:?}");
    }
    // The straps cover the whole rail on the core edge: the via is centred on it.
    assert!(
        v.iter()
            .any(|(n, at, _, _)| n == "VSS" && *at == p(1000, 0))
    );
    // No via where a VDD strap crosses a VSS rail.
    assert!(
        !v.iter()
            .any(|(_, at, _, _)| *at == p(500, 2000) || *at == p(500, 0))
    );
    // The via definition: one cut column, two rows in each 100 by 200 overlap.
    let snap = db.snapshot();
    let d = &snap.design;
    let names: Vec<_> = (0..d.via_defs.len())
        .map(|i| db.name(*d.via_defs.name.get(i)).to_owned())
        .collect();
    assert_eq!(names, ["V12_1x2_20_10_10_20"]);
    assert!(check(&snap).unwrap().clean(), "{:?}", check(&snap).unwrap());
}

#[test]
fn a_crossing_over_two_layers_gets_a_stacked_via() {
    let mut db = design(1);
    apply_supply(&mut db, &supplies());
    apply_plan(
        &mut db,
        &[rails_pattern(), straps_pattern("v3", "m3", Axis::Vertical)],
        &[strategy("rails", "rails"), strategy("straps", "v3")],
    );
    let b = build(&db.snapshot(), &[]).unwrap();
    apply_build(&mut db, &b);
    let v = vias(&db);
    assert_eq!(v.len(), 24);
    let at = p(500, 1000);
    let mut here: Vec<_> = v.iter().filter(|x| x.1 == at).map(|x| (x.2, x.3)).collect();
    here.sort_unstable();
    assert_eq!(here, [(0, 2), (2, 4)]);
    assert!(check(&db.snapshot()).unwrap().clean());
}

#[test]
fn blockages_cut_shapes_and_skip_vias() {
    let mut db = planned(1);
    let mut t = db.begin();
    // A routing blockage on m2 across the strap at x = 500 from y 1500 to 2500.
    t.add_blockage(
        BlockageKind::Routing,
        r(400, 1500, 600, 2500),
        0.0,
        Some(LayerId::new(2)),
    )
    .unwrap();
    // A routing blockage on v1 over the crossing at (1000, 2000).
    t.add_blockage(
        BlockageKind::Routing,
        r(900, 1900, 1100, 2100),
        0.0,
        Some(LayerId::new(1)),
    )
    .unwrap();
    let _ = t.commit("blockages");
    let b = build(&db.snapshot(), &[]).unwrap();
    assert_eq!(code(&b.notes[0]), "FLP0037");
    assert!(
        b.notes[0].message.starts_with("1 crossings"),
        "{}",
        b.notes[0].message
    );
    apply_build(&mut db, &b);
    let mut at500: Vec<_> = segs(&db)
        .into_iter()
        .filter(|s| s.1 == 2 && s.2.x == 500)
        .map(|s| (s.2.y, s.3.y))
        .collect();
    at500.sort_unstable();
    assert_eq!(at500, [(-100, 1500), (2500, 4100)]);
    let v = vias(&db);
    assert!(!v.iter().any(|x| x.1 == p(1000, 2000)));
    assert_eq!(v.len(), 11);
    // The check does not count the blocked crossing as missing.
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!((rep.missing, rep.blocked), (0, 1));
}

#[test]
fn macro_pins_are_made_only_for_pins_that_match_a_supply_net() {
    use super::geom::has_supply_macro_pins;
    let place_macro = |db: &mut Db, status: PlaceStatus| {
        let libs = db.snapshot().design.libs.clone().unwrap();
        let blk = libs.cell("blk").unwrap();
        let top = db.snapshot().design.top.unwrap();
        let mut t = db.begin();
        let m = t
            .add_inst(craft_db::ROOT_SCOPE, "m0", top, MasterRef::LibCell(blk))
            .unwrap();
        t.place(m, p(3000, 0), Orient::N, status).unwrap();
        let _ = t.commit("macro");
    };
    // The pins of the block are `VDD` and `VSS`: the supplies match them.
    let mut db = design(0);
    apply_supply(&mut db, &supplies());
    assert!(!has_supply_macro_pins(&db.snapshot().design), "no macro");
    place_macro(&mut db, PlaceStatus::Fixed);
    assert!(has_supply_macro_pins(&db.snapshot().design));
    // Supplies that name other pins match no pin of the block.
    let mut db = design(0);
    let other = vec![
        Supply {
            net: "VDD".into(),
            use_: SupplyUse::Power,
            pins: vec!["VCCD1".into()],
        },
        Supply {
            net: "VSS".into(),
            use_: SupplyUse::Ground,
            pins: vec!["VSSD1".into()],
        },
    ];
    apply_supply(&mut db, &other);
    place_macro(&mut db, PlaceStatus::Fixed);
    assert!(!has_supply_macro_pins(&db.snapshot().design));
    // An unplaced macro has no pin shape.
    let mut db = design(0);
    apply_supply(&mut db, &supplies());
    place_macro(&mut db, PlaceStatus::Unplaced);
    assert!(!has_supply_macro_pins(&db.snapshot().design));
}

#[test]
fn a_strategy_blockage_and_a_macro_cut_the_rails() {
    let mut db = design(0);
    let libs = db.snapshot().design.libs.clone().unwrap();
    let blk = libs.cell("blk").unwrap();
    let c = libs.cell("c").unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    let u = t
        .add_inst(craft_db::ROOT_SCOPE, "u0", top, MasterRef::LibCell(c))
        .unwrap();
    t.place(u, p(0, 0), Orient::N, PlaceStatus::Placed).unwrap();
    // The block's VDD pin spans y 900 to 1100 across its 1000 DBU at x 3000.
    let m = t
        .add_inst(craft_db::ROOT_SCOPE, "m0", top, MasterRef::LibCell(blk))
        .unwrap();
    t.place(m, p(3000, 0), Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("macro");
    apply_supply(&mut db, &supplies());
    let mut s = strategy("rails", "rails");
    s.blockages_um = vec![[1.0, 3.9, 2.0, 4.1]];
    apply_plan(&mut db, &[rails_pattern()], &[s]);
    let b = build(&db.snapshot(), &[]).unwrap();
    apply_build(&mut db, &b);
    let pieces = |y: i32| {
        let mut v: Vec<_> = segs(&db)
            .into_iter()
            .filter(|s| s.2.y == y)
            .map(|s| (s.2.x, s.3.x))
            .collect();
        v.sort_unstable();
        v
    };
    assert_eq!(pieces(4000), [(0, 1000), (2000, 5000)]);
    // The macro's pins on m1 block the rails at y 0 and 1000 from x 3000 to 4000.
    assert_eq!(pieces(1000), [(0, 3000), (4000, 5000)]);
    assert_eq!(pieces(0), [(0, 3000), (4000, 5000)]);
    assert_eq!(pieces(2000), [(0, 5000)]);
}

/// A design with hard placement blockages `covers` (x0, y0, x1, y1) and the grid built: the
/// rails, and with `straps` vertical straps on `m2` too.
fn grid_with_placement_covers(covers: &[[i32; 4]], straps: bool) -> Db {
    let mut db = design(0);
    let libs = db.snapshot().design.libs.clone().unwrap();
    let c = libs.cell("c").unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    let u = t
        .add_inst(craft_db::ROOT_SCOPE, "u0", top, MasterRef::LibCell(c))
        .unwrap();
    t.place(u, p(0, 0), Orient::N, PlaceStatus::Placed).unwrap();
    for cover in covers {
        t.add_blockage(
            BlockageKind::Placement,
            Rect {
                lo: p(cover[0], cover[1]),
                hi: p(cover[2], cover[3]),
            },
            0.0,
            None,
        )
        .unwrap();
    }
    let _ = t.commit("covers");
    apply_supply(&mut db, &supplies());
    if straps {
        apply_plan(
            &mut db,
            &[rails_pattern(), straps_pattern("v", "m2", Axis::Vertical)],
            &[strategy("rails", "rails"), strategy("straps", "v")],
        );
    } else {
        apply_plan(&mut db, &[rails_pattern()], &[strategy("rails", "rails")]);
    }
    let b = build(&db.snapshot(), &[]).unwrap();
    apply_build(&mut db, &b);
    db
}

/// The rail pieces of `m1` at height `y`, by x.
fn rail_pieces_at(db: &Db, y: i32) -> Vec<(i32, i32)> {
    let mut v: Vec<_> = segs(db)
        .into_iter()
        .filter(|s| s.1 == 0 && s.2.y == y)
        .map(|s| (s.2.x, s.3.x))
        .collect();
    v.sort_unstable();
    v
}

#[test]
fn a_rail_over_a_placement_blockage_stays_whole() {
    // The blockage holds the rows from 1500 to 3500. The rails at y 2000 and 3000 in it stay
    // whole, since a strap can stand over the blockage and meet them there; so do the rails at
    // its edges.
    let db = grid_with_placement_covers(&[[1500, 1500, 3500, 3500]], false);
    for y in [1000, 2000, 3000, 4000] {
        assert_eq!(rail_pieces_at(&db, y), [(0, 5000)], "y {y}");
    }
}

#[test]
fn a_rail_with_less_than_a_site_outside_the_blockages_is_not_made() {
    // The site is 100 wide. The blockage leaves 30 DBU at the left and 20 at the right of the
    // rails inside it: 50 DBU that cells can take, so they are not made. A rail at the edge of
    // the blockage serves the free row beside it and stays.
    let db = grid_with_placement_covers(&[[30, 1500, 4980, 3500]], false);
    assert_eq!(rail_pieces_at(&db, 1000), [(0, 5000)]);
    assert!(rail_pieces_at(&db, 2000).is_empty());
    assert!(rail_pieces_at(&db, 3000).is_empty());
    assert_eq!(rail_pieces_at(&db, 4000), [(0, 5000)]);
}

#[test]
fn user_blockages_without_macros_leave_no_floating_rail() {
    let db = grid_with_placement_covers(&[[300, 1500, 2500, 3500], [2600, 500, 4700, 2500]], true);
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.floating.values().sum::<u64>(), 0, "{rep:?}");
    assert_eq!(rep.missing, 0, "{rep:?}");
}

#[test]
fn a_strap_over_a_placement_blockage_meets_the_rail_there() {
    // The strap at x 500 stands over the blockage from 300 to 4700, and the rails in the
    // blockage reach it: a stack of vias is made inside the blockage and nothing floats.
    let db = grid_with_placement_covers(&[[300, 1500, 4700, 3500]], true);
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.floating.values().sum::<u64>(), 0, "{rep:?}");
    assert_eq!(rep.missing, 0, "{rep:?}");
    let inside = vias(&db)
        .into_iter()
        .filter(|v| (300..=4700).contains(&v.1.x) && (1500..=3500).contains(&v.1.y))
        .count();
    assert!(inside > 0);
}

/// The rails of the macro test with the spacing the layer `m1` asks for, as a table of the width
/// of the wire: 100 DBU for narrow wires and `wide` for wires of 150 DBU and more.
fn rails_around_the_macro_with(wide: i32, tables: bool) -> Vec<(i32, i32)> {
    use craft_db::library::{LayerRules, Spacing, SpacingRule, SpacingTable};
    let mut rules = vec![LayerRules::default(); 5];
    if tables {
        rules[0].spacing_tables = vec![SpacingTable::ParallelRunLength {
            lengths: vec![0],
            widths: vec![0, 150],
            spacing: vec![100, wide],
        }];
    } else {
        rules[0].spacing = vec![Spacing {
            min: 100,
            rule: SpacingRule::Plain,
        }];
    }
    rails_around_the_macro_of(rules)
}

/// The rails at the height of the pin of a macro placed across them, with the layer rules
/// `rules`.
fn rails_around_the_macro_of(rules: Vec<craft_db::library::LayerRules>) -> Vec<(i32, i32)> {
    let libs = libset_full(
        Vec::new(),
        vec![rule("V12", 0, 1, 2), rule("V23", 2, 3, 4)],
        rules,
    );
    let mut db = design_on(0, libs);
    let libs = db.snapshot().design.libs.clone().unwrap();
    let blk = libs.cell("blk").unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    let m = t
        .add_inst(craft_db::ROOT_SCOPE, "m0", top, MasterRef::LibCell(blk))
        .unwrap();
    t.place(m, p(3000, 0), Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("macro");
    apply_supply(&mut db, &supplies());
    apply_plan(&mut db, &[rails_pattern()], &[strategy("rails", "rails")]);
    let b = build(&db.snapshot(), &[]).unwrap();
    apply_build(&mut db, &b);
    let mut v: Vec<_> = segs(&db)
        .into_iter()
        .filter(|s| s.2.y == 1000)
        .map(|s| (s.2.x, s.3.x))
        .collect();
    v.sort_unstable();
    v
}

#[test]
fn a_rail_stops_the_spacing_for_its_width_from_a_macro_pin() {
    // The macro pin and the rail are 200 wide: the row of the wide wires of the table applies.
    assert_eq!(
        rails_around_the_macro_with(100, true),
        [(0, 2900), (4100, 5000)]
    );
    assert_eq!(
        rails_around_the_macro_with(400, true),
        [(0, 2600), (4400, 5000)]
    );
    assert_eq!(
        rails_around_the_macro_with(0, false),
        [(0, 2900), (4100, 5000)]
    );
}

#[test]
fn a_rail_stops_the_spacing_of_a_lef58_table_from_a_macro_pin() {
    use craft_db::library::{LayerRules, RoutingSpacingTable, RoutingTableKind};
    let mut rules = vec![LayerRules::default(); 5];
    rules[0].routing_spacing_tables = vec![RoutingSpacingTable {
        wrong_direction: false,
        same_mask: false,
        except_eol: None,
        kind: RoutingTableKind::ParallelRunLength {
            lengths: vec![0],
            widths: vec![0],
            spacing: vec![400],
            except_within: vec![None],
        },
    }];
    assert_eq!(rails_around_the_macro_of(rules), [(0, 2600), (4400, 5000)]);
}

#[test]
fn remove_by_tag_and_by_use() {
    let mut db = built(1);
    let before = db.snapshot();
    let defs_before = before.design.via_defs.len();
    let plan = remove(&db.snapshot(), &["straps".into()], None).unwrap();
    assert_eq!(plan.removed, ["straps"]);
    assert_eq!(
        (plan.segs.len(), plan.vias.len(), plan.defs.len()),
        (5, 12, 1)
    );
    assert!(plan.note.is_none());
    apply_remove(&mut db, &plan);
    assert!(segs(&db).iter().all(|s| s.5 == RouteShape::FollowPin));
    assert_eq!(segs(&db).len(), 5);
    assert!(vias(&db).is_empty());
    let snap = db.snapshot();
    let live_defs = (0..defs_before)
        .filter(|&i| *snap.design.via_defs.alive.get(i))
        .count();
    assert_eq!(live_defs, 0);
    let data = super::data_of(&snap.design).unwrap();
    assert!(data.built[0].is_some() && data.built[1].is_none());
    let e = remove(&snap, &["straps".into()], None).unwrap_err();
    assert_eq!(
        (code(&e), e.message.as_str()),
        ("FLP0025", "strategy `straps` is not built")
    );
    // Build the straps again, then remove the rails: the straps' vias on the rails go too.
    let b = build(&snap, &[]).unwrap();
    apply_build(&mut db, &b);
    let plan = remove(&db.snapshot(), &[], Some(ShapeUse::FollowPin)).unwrap();
    assert_eq!(plan.removed, ["rails"]);
    assert_eq!((plan.segs.len(), plan.vias.len()), (5, 12));
    apply_remove(&mut db, &plan);
    assert!(segs(&db).iter().all(|s| s.5 == RouteShape::Stripe));
    assert!(vias(&db).is_empty());
    let data = super::data_of(&db.snapshot().design).unwrap().clone();
    assert!(data.built[1].as_ref().unwrap().vias.is_empty());
}

/// Rails, straps on `m2` and straps on `m3` at the same positions, built: the stacks of the
/// `m3` straps share the `m1`-`m2` via with the `m2` straps.
fn shared_stacks() -> Db {
    let mut db = design(1);
    apply_supply(&mut db, &supplies());
    apply_plan(
        &mut db,
        &[
            rails_pattern(),
            straps_pattern("v2", "m2", Axis::Vertical),
            straps_pattern("v3", "m3", Axis::Vertical),
        ],
        &[
            strategy("rails", "rails"),
            strategy("s2", "v2"),
            strategy("s3", "v3"),
        ],
    );
    let b = build(&db.snapshot(), &[]).unwrap();
    apply_build(&mut db, &b);
    db
}

fn vias_at(db: &Db, at: Point) -> Vec<(u32, u32)> {
    let mut v: Vec<_> = vias(db)
        .into_iter()
        .filter(|x| x.1 == at)
        .map(|x| (x.2, x.3))
        .collect();
    v.sort_unstable();
    v
}

#[test]
fn a_via_shared_by_two_strategies_stays_until_both_are_removed() {
    let at = p(500, 1000);
    // Removing the `m2` straps keeps the `m1`-`m2` via that the `m3` stack needs.
    let mut db = shared_stacks();
    assert_eq!(vias_at(&db, at), [(0, 2), (2, 4)]);
    assert_eq!(vias(&db).len(), 24);
    let plan = remove(&db.snapshot(), &["s2".into()], None).unwrap();
    assert!(plan.note.is_none());
    apply_remove(&mut db, &plan);
    assert_eq!(vias_at(&db, at), [(0, 2), (2, 4)]);
    assert_eq!(vias(&db).len(), 24);
    let rep = check(&db.snapshot()).unwrap();
    assert!(rep.clean(), "{rep:?}");
    // Then the `m3` straps: nothing is left, and no record is stale.
    let plan = remove(&db.snapshot(), &["s3".into()], None).unwrap();
    assert!(plan.note.is_none());
    apply_remove(&mut db, &plan);
    assert!(vias(&db).is_empty());
    // The other order: removing the `m3` straps first keeps the vias of the `m2` straps.
    let mut db = shared_stacks();
    let plan = remove(&db.snapshot(), &["s3".into()], None).unwrap();
    apply_remove(&mut db, &plan);
    assert_eq!(vias_at(&db, at), [(0, 2)]);
    assert_eq!(vias(&db).len(), 12);
    assert!(check(&db.snapshot()).unwrap().clean());
    // Removing the rails removes every via that lands on them, shared or not.
    let mut db = shared_stacks();
    let plan = remove(&db.snapshot(), &["rails".into()], None).unwrap();
    assert!(plan.note.is_none());
    apply_remove(&mut db, &plan);
    assert!(vias(&db).is_empty());
    let data = super::data_of(&db.snapshot().design).unwrap().clone();
    assert!(data.built[1].as_ref().unwrap().vias.is_empty());
    assert!(data.built[2].as_ref().unwrap().vias.is_empty());
}

#[test]
fn remove_clears_stale_other_on_kept_shared_via_record() {
    let mut db = shared_stacks();
    // Strategy 2 (`s3`) shares a via with strategy 1 (`s2`) and with strategy 0 (`rails`).
    // Give `s3`'s first via record `other = Some(1)` (pointing at `s2`) while also recording
    // that via on `rails` (`other = None`) so removing `s2` keeps the via alive.
    let mut data = super::data_of(&db.snapshot().design).unwrap().clone();
    let s3_built = data.built[2].as_mut().unwrap();
    let shared_def = s3_built.via_defs[s3_built.vias[0].def as usize].clone();
    let mut kept_rec = s3_built.vias[0];
    kept_rec.other = None;
    s3_built.vias[0].other = Some(1);
    let rails_built = data.built[0].as_mut().unwrap();
    let def_idx = rails_built
        .via_defs
        .iter()
        .position(|d| d == &shared_def)
        .unwrap_or_else(|| {
            rails_built.via_defs.push(shared_def);
            rails_built.via_defs.len() - 1
        });
    kept_rec.def = u32::try_from(def_idx).unwrap();
    rails_built.vias.push(kept_rec);
    let mut t = db.begin();
    t.set_extension(Arc::new(data)).unwrap();
    let _ = t.commit("seed");

    let plan = remove(&db.snapshot(), &["s2".into()], None).unwrap();
    apply_remove(&mut db, &plan);
    let snap = db.snapshot();
    let after = super::data_of(&snap.design).unwrap();
    let s3_after = after.built[2].as_ref().unwrap();
    assert!(
        s3_after.vias.iter().all(|r| r.other != Some(1)),
        "kept via record still points at removed strategy 1: {:?}",
        s3_after.vias
    );
}

#[test]
fn removing_shapes_deleted_elsewhere_is_a_note() {
    let mut db = built(1);
    let mut t = db.begin();
    t.delete_seg(SegId::new(0)).unwrap();
    let _ = t.commit("edit");
    let plan = remove(&db.snapshot(), &["rails".into()], None).unwrap();
    let n = plan.note.unwrap();
    assert_eq!(code(&n), "FLP0031");
    assert!(n.message.starts_with("1 recorded shapes"), "{}", n.message);
}

fn apply_remove(db: &mut Db, plan: &super::remove::RemovePlan) {
    let mut t = db.begin();
    for &v in &plan.vias {
        t.delete_via(v).unwrap();
    }
    for &s in &plan.segs {
        t.delete_seg(s).unwrap();
    }
    for &d in &plan.defs {
        t.delete_via_def(d).unwrap();
    }
    t.set_extension(Arc::new(plan.data.clone())).unwrap();
    let _ = t.commit("remove");
}

#[test]
fn check_finds_unreached_pins_missing_vias_and_floating_shapes() {
    let mut db = built(2);
    assert!(check(&db.snapshot()).unwrap().clean());
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let top = snap.design.top.unwrap();
    let mut t = db.begin();
    // A cell half a row up: its rail pins sit between the rails.
    let u = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "off",
            top,
            MasterRef::LibCell(libs.cell("c").unwrap()),
        )
        .unwrap();
    t.place(u, p(1200, 500), Orient::N, PlaceStatus::Placed)
        .unwrap();
    // A via less at the crossing of the VDD strap at x 500 and the rail at y 1000.
    let k = (0..snap.design.vias.len())
        .find(|&i| *snap.design.vias.at.get(i) == p(500, 1000))
        .unwrap();
    t.delete_via(craft_core::id::ViaId::new(k)).unwrap();
    // A piece of VSS wiring on m3 that touches nothing.
    let vss = super::supply::top_net(&snap.design, top, "VSS").unwrap();
    t.add_seg(craft_db::Seg {
        mask: None,
        net: vss,
        layer: LayerId::new(4),
        a: p(100, 100),
        b: p(300, 100),
        width: 100,
        ext_a: None,
        ext_b: None,
        kind: RouteKind::Special,
        status: RouteStatus::Fixed,
        shape: RouteShape::Stripe,
        form: craft_db::SegForm::Path,
    })
    .unwrap();
    let _ = t.commit("break");
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.unreached, 2);
    assert_eq!(rep.unreached_list, ["off/VDD", "off/VSS"]);
    assert_eq!(rep.missing, 1);
    assert_eq!(rep.missing_list, ["VDD (450, 900) m1-m2"]);
    // The VDD strap at 500 lost its only via to the rail at 1000 but keeps the one at 3000;
    // the m3 piece floats.
    assert_eq!(rep.floating.get("VSS"), Some(&1));
    assert_eq!(rep.floating.get("VDD"), Some(&0));
    let codes: Vec<_> = rep.errors().iter().map(|e| code(e).to_owned()).collect();
    assert_eq!(codes, ["FLP0028", "FLP0029", "FLP0030"]);
}

#[test]
fn a_pin_on_a_rail_that_is_not_joined_to_the_grid_is_disjoint_not_unreached() {
    let mut db = built(2);
    assert!(check(&db.snapshot()).unwrap().clean());
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let top = snap.design.top.unwrap();
    let mut t = db.begin();
    // A cell half a row up, with its own rail pieces on `m1` that touch nothing else: its pins
    // touch wires of their nets, but not wires of the grid.
    let u = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "off",
            top,
            MasterRef::LibCell(libs.cell("c").unwrap()),
        )
        .unwrap();
    t.place(u, p(1200, 500), Orient::N, PlaceStatus::Placed)
        .unwrap();
    for (net, y) in [("VDD", 1500), ("VSS", 500)] {
        let net = super::supply::top_net(&snap.design, top, net).unwrap();
        t.add_seg(craft_db::Seg {
            mask: None,
            net,
            layer: LayerId::new(0),
            a: p(1200, y),
            b: p(1400, y),
            width: 200,
            ext_a: None,
            ext_b: None,
            kind: RouteKind::Special,
            status: RouteStatus::Fixed,
            shape: RouteShape::FollowPin,
            form: craft_db::SegForm::Path,
        })
        .unwrap();
    }
    let _ = t.commit("island");
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.unreached, 0);
    assert_eq!((rep.disjoint, rep.pins), (2, 6));
    assert_eq!(rep.disjoint_list, ["off/VDD", "off/VSS"]);
    assert_eq!(rep.floating.get("VDD"), Some(&1));
    assert_eq!(rep.floating.get("VSS"), Some(&1));
    let errors = rep.errors();
    let found = errors.iter().find(|e| code(e) == "FLP0167").unwrap();
    assert_eq!(
        found.message,
        "2 of 6 PG pins touch only wires that are not joined to the main power grid of their net, for example off/VDD, off/VSS"
    );
    assert!(errors.iter().all(|e| code(e) != "FLP0028"));
}

#[test]
fn the_pins_of_a_macro_with_no_strap_over_it_are_disjoint() {
    let mut db = design(1);
    let libs = db.snapshot().design.libs.clone().unwrap();
    let blk = libs.cell("blk").unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    let m = t
        .add_inst(craft_db::ROOT_SCOPE, "m0", top, MasterRef::LibCell(blk))
        .unwrap();
    t.place(m, p(3000, 10_000), Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("macro");
    apply_supply(&mut db, &supplies());
    // The macro stands above the rows, where no strap runs.
    let straps = strategy("straps", "v");
    let pins = PatternParams {
        name: "mp".into(),
        spec: PatternSpec::MacroPins,
    };
    let mut mp = strategy("mp", "mp");
    mp.region_um = Some([0.0, 0.0, 6.0, 12.0]);
    apply_plan(
        &mut db,
        &[
            rails_pattern(),
            straps_pattern("v", "m2", Axis::Vertical),
            pins,
        ],
        &[strategy("rails", "rails"), straps, mp],
    );
    let b = build(&db.snapshot(), &[]).unwrap();
    apply_build(&mut db, &b);
    let rep = check(&db.snapshot()).unwrap();
    // The pin shapes of the macro are wires of its nets, so the pins touch a wire, but those
    // wires are in no piece of the grid.
    assert_eq!(rep.unreached, 0, "{rep:?}");
    assert_eq!(rep.disjoint_list, ["m0/VDD", "m0/VSS"], "{rep:?}");
    assert!(rep.errors().iter().any(|e| code(e) == "FLP0167"));
}

#[test]
fn the_check_ignores_the_blockages_of_strategies() {
    let mut db = design(1);
    apply_supply(&mut db, &supplies());
    // `other` keeps out of the crossing of the VDD strap at x 500 and the rail at y 1000; it
    // has no shape there and is not built.
    let mut other = strategy("other", "v");
    other.region_um = Some([0.0, 0.0, 5.0, 4.0]);
    other.blockages_um = vec![[0.4, 0.9, 0.6, 1.1]];
    apply_plan(
        &mut db,
        &[rails_pattern(), straps_pattern("v", "m2", Axis::Vertical)],
        &[strategy("rails", "rails"), strategy("straps", "v"), other],
    );
    let b = build(&db.snapshot(), &["rails".into(), "straps".into()]).unwrap();
    apply_build(&mut db, &b);
    let rep = check(&db.snapshot()).unwrap();
    assert!(rep.clean() && rep.blocked == 0, "{rep:?}");
    // Without its via the crossing is missing, not blocked by `other`.
    let snap = db.snapshot();
    let k = (0..snap.design.vias.len())
        .find(|&i| *snap.design.vias.at.get(i) == p(500, 1000))
        .unwrap();
    let mut t = db.begin();
    t.delete_via(craft_core::id::ViaId::new(k)).unwrap();
    let _ = t.commit("break");
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!((rep.missing, rep.blocked), (1, 0), "{rep:?}");
    assert_eq!(rep.missing_list, ["VDD (450, 900) m1-m2"]);
}

#[test]
fn a_rails_only_grid_floats_each_rail_but_one() {
    let mut db = planned(1);
    let b = build(&db.snapshot(), &["rails".into()]).unwrap();
    apply_build(&mut db, &b);
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.floating.get("VDD"), Some(&1));
    assert_eq!(rep.floating.get("VSS"), Some(&2));
}

#[test]
fn the_build_is_deterministic() {
    let a = planned(3);
    let b = planned(3);
    let pa = build(&a.snapshot(), &[]).unwrap();
    let pb = build(&b.snapshot(), &[]).unwrap();
    assert_eq!(pa.segs, pb.segs);
    assert_eq!(pa.vias, pb.vias);
    assert_eq!(pa.new_defs, pb.new_defs);
    assert_eq!(pa.data, pb.data);
    assert_eq!(pa.data.to_bytes().unwrap(), pb.data.to_bytes().unwrap());
}

#[test]
fn rails_need_cells_with_rail_pins() {
    let mut db = design(0);
    apply_supply(&mut db, &supplies());
    let mut pat = rails_pattern();
    pat.spec = PatternSpec::Rails {
        layer: Some("m2".into()),
        pin_layer: None,
    };
    apply_plan(&mut db, &[pat], &[strategy("rails", "rails")]);
    let e = build(&db.snapshot(), &[]).unwrap_err();
    assert_eq!(code(&e), "FLP0026");
    assert!(
        e.message
            .contains("no cell of the design has a pin of nets VDD, VSS on layer `m2`"),
        "{}",
        e.message
    );
}

#[test]
fn masters_that_disagree_on_a_rail_are_flp0026() {
    let mut odd = master("c2", MasterClass::Core, 200);
    odd.pins[1].shapes = vec![m1(r(0, 880, 200, 1100))];
    let mut db = Db::new();
    let libs = libset(vec![odd]);
    let (c, c2) = (libs.cell("c").unwrap(), libs.cell("c2").unwrap());
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "a", top, MasterRef::LibCell(c))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "b", top, MasterRef::LibCell(c2))
        .unwrap();
    t.add_row("ROW_0", "core", p(0, 0), Orient::N, 10, p(100, 0));
    let _ = t.commit("d");
    apply_supply(&mut db, &supplies());
    apply_plan(&mut db, &[rails_pattern()], &[strategy("rails", "rails")]);
    let e = build(&db.snapshot(), &[]).unwrap_err();
    assert_eq!(code(&e), "FLP0026");
    assert!(e.message.contains("masters `c` and `c2`"), "{}", e.message);
}

#[test]
fn a_crossing_too_small_for_a_cut_is_skipped_with_a_note() {
    let mut db = design(1);
    apply_supply(&mut db, &supplies());
    let mut thin = straps_pattern("v", "m2", Axis::Vertical);
    if let PatternSpec::Straps { width_um, .. } = &mut thin.spec {
        *width_um = 0.06;
    }
    apply_plan(
        &mut db,
        &[rails_pattern(), thin],
        &[strategy("rails", "rails"), strategy("straps", "v")],
    );
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(b.vias.is_empty());
    let n = &b.notes[0];
    assert_eq!(code(n), "FLP0042");
    assert!(
        n.message.starts_with("15 crossings overlap too little for a via and get none, the first: net `VDD` at (500, 1000), via rule `V12` between `m1` and `m2`: no cut of 50 by 50 DBU fits an overlap of 60 by 200 DBU"),
        "{}",
        n.message
    );
    apply_build(&mut db, &b);
    // VSS straps at 960, 2960 and 4960 (60 wide), VDD at 500, 2500, 4500.
    assert_eq!(check(&db.snapshot()).unwrap().missing, 15);
}

#[test]
fn a_layer_pair_without_a_generate_rule_is_flp0027() {
    let mut db = design_on(1, libset_rules(Vec::new(), vec![rule("V12", 0, 1, 2)]));
    apply_supply(&mut db, &supplies());
    apply_plan(
        &mut db,
        &[rails_pattern(), straps_pattern("v3", "m3", Axis::Vertical)],
        &[strategy("rails", "rails"), strategy("straps", "v3")],
    );
    let e = build(&db.snapshot(), &[]).unwrap_err();
    assert_eq!(code(&e), "FLP0027");
    assert!(
        e.message
            .contains("no generate via rule between `m2` and `m3`"),
        "{}",
        e.message
    );
}

#[test]
fn a_supply_net_missing_from_the_netlist_is_flp0040() {
    // A stored plan whose supply net the top module does not have (as a checkpoint could hold).
    let mut db = planned(1);
    let mut data: PdnData = super::data_of(&db.snapshot().design).unwrap().clone();
    data.supplies[0].net = "VDDX".into();
    for s in &mut data.strategies {
        s.nets[0] = "VDDX".into();
    }
    let mut t = db.begin();
    t.set_extension(Arc::new(data)).unwrap();
    let _ = t.commit("x");
    let e = build(&db.snapshot(), &[]).unwrap_err();
    assert_eq!(
        (code(&e), e.message.as_str()),
        (
            "FLP0040",
            "supply net `VDDX` is not a net of the top module; run `floorplan.supply_nets`"
        )
    );
}

#[test]
fn a_macro_pin_the_grid_does_not_reach_is_an_unreached_pin() {
    let mut db = built(1);
    let libs = db.snapshot().design.libs.clone().unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    let m = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "m0",
            top,
            MasterRef::LibCell(libs.cell("blk").unwrap()),
        )
        .unwrap();
    t.place(m, p(3000, 1500), Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("macro");
    let rep = check(&db.snapshot()).unwrap();
    // Two of the three supply pins of the macro have no shape of their net under them.
    assert_eq!(rep.unreached, 2);
}

#[test]
fn build_needs_rows_and_a_plan() {
    let db = design(1);
    let e = build(&db.snapshot(), &[]).unwrap_err();
    assert_eq!(code(&e), "FLP0039");
    let e = remove(&db.snapshot(), &[], None).unwrap_err();
    assert_eq!(code(&e), "FLP0039");
    let mut db = Db::new();
    let libs = libset(Vec::new());
    let c = libs.cell("c").unwrap();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "a", top, MasterRef::LibCell(c))
        .unwrap();
    let _ = t.commit("d");
    apply_supply(&mut db, &supplies());
    apply_plan(&mut db, &[rails_pattern()], &[strategy("rails", "rails")]);
    let e = build(&db.snapshot(), &[]).unwrap_err();
    assert_eq!(code(&e), "FLP0036");
}

#[test]
fn declaring_supplies_again_drops_strategies_of_gone_nets_with_a_warning() {
    let mut db = design(1);
    apply_supply(&mut db, &supplies());
    let mut vdd_only = strategy("vdd_straps", "v");
    vdd_only.nets = Some(vec!["VDD".into()]);
    apply_plan(
        &mut db,
        &[rails_pattern(), straps_pattern("v", "m2", Axis::Vertical)],
        &[
            strategy("rails", "rails"),
            vdd_only,
            strategy("straps", "v"),
        ],
    );
    // The same nets again: nothing is dropped.
    let same = supply_nets(&db.snapshot(), &supplies()).unwrap();
    assert!(same.dropped.is_none());
    assert_eq!(same.data.strategies.len(), 3);
    // Without VSS, `rails` and `straps` (both on VDD and VSS) go; `vdd_straps` stays.
    let vdd = vec![supplies()[0].clone()];
    let plan = supply_nets(&db.snapshot(), &vdd).unwrap();
    let names: Vec<_> = plan
        .data
        .strategies
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, ["vdd_straps"]);
    assert_eq!(plan.data.built.len(), 1);
    let w = plan.dropped.unwrap();
    assert_eq!(code(&w), "FLP0043");
    assert_eq!(w.severity(), craft_api::diag::Severity::Warning);
    assert_eq!(
        w.message,
        "2 strategies name supply nets that are no longer declared and are dropped: `rails` (`VSS`), `straps` (`VSS`); declare them again with `floorplan.pdn_plan`"
    );
}

#[test]
fn supply_pins_name_the_pg_pins_of_the_cells_per_net() {
    let mut db = design(2);
    assert!(
        super::supply::supply_pins(&db.snapshot().design)
            .unwrap()
            .is_empty()
    );
    apply_supply(&mut db, &supplies());
    let snap = db.snapshot();
    let got: Vec<_> = super::supply::supply_pins(&snap.design)
        .unwrap()
        .into_iter()
        .map(|s| (snap.design.net_name(s.net).into_owned(), s.use_, s.pins))
        .collect();
    assert_eq!(
        got,
        [
            (
                "VDD".to_owned(),
                SupplyUse::Power,
                vec!["VB".to_owned(), "VDD".to_owned()]
            ),
            ("VSS".to_owned(), SupplyUse::Ground, vec!["VSS".to_owned()]),
        ]
    );
    // A stored supply net that the top module does not have is FLP0040.
    let mut data: PdnData = super::data_of(&snap.design).unwrap().clone();
    data.supplies[1].net = "VSSX".into();
    let mut t = db.begin();
    t.set_extension(Arc::new(data)).unwrap();
    let _ = t.commit("x");
    let e = super::supply::supply_pins(&db.snapshot().design).unwrap_err();
    assert_eq!(code(&e), "FLP0040");
    assert!(e.message.contains("`VSSX`"), "{}", e.message);
}

#[test]
fn def_supply_pins_skips_pin_names_used_as_signal_pins_on_another_master() {
    let mut sig = master("sig", MasterClass::Core, 200);
    sig.pins.retain(|p| p.name != "VB");
    sig.pins.push(pin("VB", PinUse::Signal, Vec::new()));
    sig.pins.sort_by(|a, b| a.name.cmp(&b.name));
    let libs = libset(vec![sig]);
    let sig_id = libs.cell("sig").unwrap();
    let mut db = design_on(1, libs);
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    let u = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "usig",
            top,
            MasterRef::LibCell(sig_id),
        )
        .unwrap();
    t.place(u, p(400, 0), Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("add sig");
    apply_supply(&mut db, &supplies());
    let snap = db.snapshot();
    // `supply_pins` keeps `VB` for PG-only checks, while `def_supply_pins` skips it so DEF
    // `( * VB )` does not tie `sig`'s signal pin to `VDD`.
    let pg = super::supply::supply_pins(&snap.design).unwrap();
    assert_eq!(pg[0].pins, ["VB", "VDD"]);
    let def_pins = super::supply::def_supply_pins(&snap.design).unwrap();
    assert_eq!(def_pins[0].pins, ["VDD"]);
    assert_eq!(def_pins[1].pins, ["VSS"]);
}

#[test]
fn a_built_grid_refuses_a_new_plan_or_supply() {
    let db = built(1);
    let snap = db.snapshot();
    let e = plan(
        &snap,
        &[rails_pattern()],
        &[strategy("r", "rails")],
        &[],
        &[],
    )
    .unwrap_err();
    assert_eq!(code(&e), "FLP0024");
    let e = supply_nets(&snap, &supplies()).unwrap_err();
    assert_eq!(code(&e), "FLP0024");
}

#[test]
fn a_record_with_bad_numbers_is_refused() {
    let db = built(1);
    let mut data: PdnData = super::data_of(&db.snapshot().design).unwrap().clone();
    if let super::data::PatternKind::Straps { pitch, .. } = &mut data.patterns[1].kind {
        *pitch = 0;
    }
    let e = PdnData::from_bytes(&data.to_bytes().unwrap()).unwrap_err();
    assert_eq!(e, "pattern `v` has a bad width, spacing, pitch or offset");
}

#[test]
fn the_record_survives_a_checkpoint() {
    let db = built(1);
    let data: PdnData = super::data_of(&db.snapshot().design).unwrap().clone();
    let bytes = data.to_bytes().unwrap();
    assert_eq!(PdnData::from_bytes(&bytes).unwrap(), data);
}

fn taps(db: &Db, p: &TapParams) -> crate::tap::TapPlan {
    tapcells(&db.snapshot(), p).unwrap()
}

fn tap_params(distance_um: f64, endcap: bool) -> TapParams {
    TapParams {
        tap_master: "tap".into(),
        distance_um,
        endcap_master: endcap.then(|| "cap".into()),
        cover: TapCover::Placed,
    }
}

/// The rows of `db` as a trial floorplan lists them.
fn overlay_rows(db: &Db) -> Vec<craft_db::OverlayRow> {
    use craft_core::names::NameLookup as _;
    let snap = db.snapshot();
    let d = &snap.design;
    let t = &d.rows;
    (0..t.len())
        .filter(|&i| *t.alive.get(i))
        .map(|i| craft_db::OverlayRow {
            name: d.name(*t.name.get(i)).to_owned(),
            site: d.name(*t.site.get(i)).to_owned(),
            origin: *t.origin.get(i),
            orient: *t.orient.get(i),
            count: *t.count.get(i),
            step: *t.step.get(i),
        })
        .collect()
}

#[test]
fn trial_taps_are_the_taps_of_the_same_rows() {
    let db = design(0);
    let libs = db.snapshot().design.libs.clone().unwrap();
    for (dist, cap) in [(1.0, false), (1.0, true), (2.5, false)] {
        let p = tap_params(dist, cap);
        let on_design = taps(&db, &p);
        let on_trial = crate::tap::trial_taps(&libs, &overlay_rows(&db), &[], &p).unwrap();
        assert!(on_design.taps > 0);
        assert_eq!(on_trial, on_design, "{dist} {cap}");
    }
    // A trial without rows, and a bad distance, are refused as for the design.
    let e = crate::tap::trial_taps(&libs, &[], &[], &tap_params(1.0, false)).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0036");
    let e = crate::tap::trial_taps(&libs, &overlay_rows(&db), &[], &tap_params(0.05, false))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0032");
}

#[test]
fn taps_form_a_checkerboard() {
    let db = design(0);
    let plan = taps(&db, &tap_params(1.0, false));
    let mut by_row: Vec<Vec<i32>> = vec![Vec::new(); 4];
    for i in &plan.insts {
        let row = usize::try_from(i.at.y / 1000).unwrap();
        by_row[row].push(i.at.x);
        assert_eq!(i.orient, if row % 2 == 0 { Orient::N } else { Orient::FS });
    }
    // Rows 0 and 3 are edge rows: pitch 1000 (the distance), start at 1000. Rows 1 and 2:
    // pitch 2000; row 2 (N) starts at half a pitch, row 1 (FS) at a whole one.
    assert_eq!(by_row[0], [1000, 2000, 3000, 4000]);
    assert_eq!(by_row[3], [1000, 2000, 3000, 4000]);
    assert_eq!(by_row[1], [2000, 4000]);
    assert_eq!(by_row[2], [1000, 3000]);
    assert_eq!(plan.taps, 12);
    assert_eq!(plan.insts[0].name, "TAP_ROW_0_0");
    assert!(plan.notes.is_empty());
}

#[test]
fn taps_move_past_cells_and_end_caps_go_to_row_ends() {
    // A cell of 200 at x = 0 and x = 400 in row 0, and one at 1000 to 1200.
    let mut db = design(2);
    let libs = db.snapshot().design.libs.clone().unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    let u = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "x",
            top,
            MasterRef::LibCell(libs.cell("c").unwrap()),
        )
        .unwrap();
    t.place(u, p(1000, 0), Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("x");
    let plan = taps(&db, &tap_params(1.0, true));
    let row0: Vec<_> = plan
        .insts
        .iter()
        .filter(|i| i.at.y == 0)
        .map(|i| (i.name.clone(), i.at.x))
        .collect();
    // The left end of row 0 holds u0, so its left end cap is skipped; the first tap position
    // (1000) holds the cell `x`, so the tap moves to the next free site.
    assert_eq!(
        row0,
        [
            ("ENDCAP_ROW_0_R".to_owned(), 4800),
            ("TAP_ROW_0_0".to_owned(), 1200),
            ("TAP_ROW_0_1".to_owned(), 2200),
            ("TAP_ROW_0_2".to_owned(), 3200),
            ("TAP_ROW_0_3".to_owned(), 4200),
        ]
    );
    assert_eq!((plan.endcaps, plan.endcaps_skipped), (7, 1));
}

#[test]
fn with_fixed_covers_a_tap_lands_on_a_movable_cell() {
    // The cell `x` at 1000 in row 0 is movable: with `TapCover::Fixed` it covers nothing, so
    // the first tap stays at 1000; fixed, it covers the position again.
    for (status, first) in [(PlaceStatus::Placed, 1000), (PlaceStatus::Fixed, 1200)] {
        let mut db = design(2);
        let libs = db.snapshot().design.libs.clone().unwrap();
        let top = db.snapshot().design.top.unwrap();
        let mut t = db.begin();
        let u = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "x",
                top,
                MasterRef::LibCell(libs.cell("c").unwrap()),
            )
            .unwrap();
        t.place(u, p(1000, 0), Orient::N, status).unwrap();
        let _ = t.commit("x");
        let plan = taps(
            &db,
            &TapParams {
                cover: TapCover::Fixed,
                ..tap_params(1.0, false)
            },
        );
        let tap0 = plan
            .insts
            .iter()
            .find(|i| i.name == "TAP_ROW_0_0")
            .map(|i| i.at.x);
        assert_eq!(tap0, Some(first), "{status:?}");
    }
}

#[test]
fn a_named_core_class_tap_master_is_taken_with_a_note() {
    let db = design(0);
    let snap = db.snapshot();
    let plan = tapcells(
        &snap,
        &TapParams {
            tap_master: "c".into(),
            distance_um: 1.0,
            endcap_master: None,
            cover: TapCover::Placed,
        },
    )
    .unwrap();
    assert!(plan.taps > 0);
    let n: Vec<_> = plan
        .notes
        .iter()
        .filter(|n| n.code().as_str() == "FLP0168")
        .collect();
    assert_eq!(n.len(), 1);
    assert!(
        n[0].message.contains("`c` is of class CORE") && n[0].message.contains("CORE WELLTAP"),
        "{}",
        n[0].message
    );
    // A well tap master gives no such note.
    let plan = taps(&db, &tap_params(1.0, false));
    assert!(plan.notes.iter().all(|n| n.code().as_str() != "FLP0168"));
}

#[test]
fn tap_parameters_and_names_are_checked() {
    let db = design(0);
    let snap = db.snapshot();
    let e = tapcells(
        &snap,
        &TapParams {
            tap_master: "blk".into(),
            ..tap_params(1.0, false)
        },
    )
    .unwrap_err();
    assert_eq!(code(&e), "FLP0032");
    assert!(e.message.contains("not a well tap cell"), "{}", e.message);
    let e = tapcells(&snap, &tap_params(0.05, false)).unwrap_err();
    assert!(
        code(&e) == "FLP0032" && e.message.contains("below the tap width"),
        "{}",
        e.message
    );
    let e = tapcells(
        &snap,
        &TapParams {
            endcap_master: Some("blk2".into()),
            ..tap_params(1.0, false)
        },
    )
    .unwrap_err();
    assert!(code(&e) == "FLP0032" && e.message.contains("`blk2` is not a cell"));
    let mut db = design(0);
    let top = db.snapshot().design.top.unwrap();
    let libs = db.snapshot().design.libs.clone().unwrap();
    let mut t = db.begin();
    t.add_inst(
        craft_db::ROOT_SCOPE,
        "TAP_ROW_2_1",
        top,
        MasterRef::LibCell(libs.cell("c").unwrap()),
    )
    .unwrap();
    let _ = t.commit("x");
    let e = tapcells(&db.snapshot(), &tap_params(1.0, false)).unwrap_err();
    assert_eq!(
        (code(&e), e.message.as_str()),
        (
            "FLP0033",
            "the top module has an instance named `TAP_ROW_2_1` already, or two rows give it"
        )
    );
}

#[test]
fn tap_covers_are_matched_to_the_rows_they_meet_only() {
    // 12 cells in row 0, a cell in row 2 at x 600, and a blockage over rows 1 and 2 at x 2000.
    let mut db = design(12);
    let libs = db.snapshot().design.libs.clone().unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    let u = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "x",
            top,
            MasterRef::LibCell(libs.cell("c").unwrap()),
        )
        .unwrap();
    t.place(u, p(600, 2000), Orient::N, PlaceStatus::Placed)
        .unwrap();
    t.add_blockage(
        BlockageKind::Placement,
        r(2000, 1500, 2300, 2500),
        0.0,
        None,
    )
    .unwrap();
    let _ = t.commit("x");
    crate::tap::COVER_ROW_PAIRS.with(|c| c.set(0));
    let plan = taps(&db, &tap_params(1.0, false));
    // Each cell meets one row, the blockage two: 15 pairs, not 4 rows times 14 covers.
    assert_eq!(crate::tap::COVER_ROW_PAIRS.with(std::cell::Cell::get), 15);
    let at = |y: i32| -> Vec<i32> {
        plan.insts
            .iter()
            .filter(|i| i.at.y == y)
            .map(|i| i.at.x)
            .collect()
    };
    // Row 0 (edge, pitch 1000 from 1000): the cells cover 200 of every 400 from 0 to 4600;
    // 1000 is free, 2000, 3200 and 4400 are covered and move to the next free site.
    assert_eq!(at(0), [1000, 2200, 3400, 4600]);
    // Row 1 (FS, pitch 2000 from 2000): the blockage covers 2000 to 2300.
    assert_eq!(at(1000), [2300, 4300]);
    // Row 2 (N, pitch 2000 from 1000): the cell at 600 to 800 is not in the way; the second
    // position, 3000, is free.
    assert_eq!(at(2000), [1000, 3000]);
}

#[test]
fn a_covered_row_skips_tap_positions() {
    let mut db = design(0);
    let mut t = db.begin();
    t.add_blockage(BlockageKind::Placement, r(0, 0, 5000, 1000), 0.0, None)
        .unwrap();
    let _ = t.commit("b");
    let plan = taps(&db, &tap_params(1.0, false));
    assert!(plan.insts.iter().all(|i| i.at.y != 0));
    let n = &plan.notes[0];
    assert_eq!(
        (code(n), n.message.as_str()),
        (
            "FLP0034",
            "4 tap positions are covered and have no free site within one pitch"
        )
    );
}

#[test]
fn taps_and_rails_check_clean() {
    let mut db = design(0);
    let plan = taps(&db, &tap_params(1.0, true));
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    for i in &plan.insts {
        let u = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &i.name,
                top,
                MasterRef::LibCell(i.cell),
            )
            .unwrap();
        t.place(u, i.at, i.orient, PlaceStatus::Fixed).unwrap();
    }
    let _ = t.commit("taps");
    apply_supply(&mut db, &supplies());
    apply_plan(
        &mut db,
        &[rails_pattern(), straps_pattern("v", "m2", Axis::Vertical)],
        &[strategy("rails", "rails"), strategy("straps", "v")],
    );
    let b = build(&db.snapshot(), &[]).unwrap();
    apply_build(&mut db, &b);
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.pins, 2 * u64::from(plan.taps + plan.endcaps));
    assert!(rep.clean(), "{rep:?}");
}

/// The patterns of a grid of two follow pin layers and vertical straps on `m3`, 300 DBU wide:
/// rails on `m1` from the cells, rails on `m2` from the `m1` pins, straps of VDD at x 500, 2500,
/// 4500 and of VSS at 1200, 3200.
fn two_rail_patterns() -> (Vec<PatternParams>, Vec<StrategyParams>) {
    (
        vec![
            PatternParams {
                name: "rails_m1".into(),
                spec: PatternSpec::Rails {
                    layer: Some("m1".into()),
                    pin_layer: None,
                },
            },
            PatternParams {
                name: "rails_m2".into(),
                spec: PatternSpec::Rails {
                    layer: Some("m2".into()),
                    pin_layer: Some("m1".into()),
                },
            },
            PatternParams {
                name: "straps".into(),
                spec: PatternSpec::Straps {
                    layer: "m3".into(),
                    axis: Axis::Vertical,
                    width_um: 0.3,
                    spacing_um: 0.4,
                    pitch_um: 2.0,
                    offset_um: 0.5,
                },
            },
        ],
        vec![
            strategy("rails_m1", "rails_m1"),
            strategy("rails_m2", "rails_m2"),
            strategy("straps", "straps"),
        ],
    )
}

fn connect(bottom: &str, top: &str) -> ConnectParams {
    ConnectParams {
        bottom: bottom.into(),
        top: top.into(),
    }
}

/// The array of three cuts of 50 between `m2` and `m3`.
fn array23() -> ViaArrayParams {
    ViaArrayParams {
        name: "A23".into(),
        bottom: "m2".into(),
        top: "m3".into(),
        cut_size_um: [0.05, 0.05],
        cut_pitch_um: [0.1, 0.1],
        rows: 1,
        cols: 3,
        enclosure_bottom_um: [0.01, 0.0],
        enclosure_top_um: [0.0, 0.02],
    }
}

/// The grid of [`two_rail_patterns`] planned with `connects` and `arrays`.
fn two_rails(connects: &[ConnectParams], arrays: &[ViaArrayParams]) -> Db {
    let mut db = design(2);
    apply_supply(&mut db, &supplies());
    let (pats, strats) = two_rail_patterns();
    let data = plan(&db.snapshot(), &pats, &strats, connects, arrays).unwrap();
    let mut t = db.begin();
    t.set_extension(Arc::new(data)).unwrap();
    let _ = t.commit("plan");
    db
}

/// The grid of the plan the platform of the reference has: `m1` and `m2` joined along the rails,
/// `m2` to `m3` by the via array.
fn reference_like() -> Db {
    let mut db = two_rails(&[connect("m1", "m2"), connect("m2", "m3")], &[array23()]);
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(b.notes.is_empty(), "{:?}", b.notes);
    apply_build(&mut db, &b);
    db
}

#[test]
fn follow_pins_on_a_second_layer_take_the_cell_pins() {
    let mut db = two_rails(&[connect("m1", "m2")], &[]);
    let b = build(&db.snapshot(), &["rails_m1".into(), "rails_m2".into()]).unwrap();
    apply_build(&mut db, &b);
    let snap = db.snapshot();
    let rails_on = |l: u32| -> Vec<(i32, i32)> {
        let t = &snap.design.segs;
        let mut v: Vec<(i32, i32)> = (0..t.len())
            .filter(|&i| t.layer.get(i).raw() == l)
            .map(|i| (t.a.get(i).y, *t.width.get(i)))
            .collect();
        v.sort_unstable();
        v
    };
    // One rail per row edge, at the centre and width of the `m1` pin: 200 wide.
    let want = [(0, 200), (1000, 200), (2000, 200), (3000, 200), (4000, 200)];
    assert_eq!(rails_on(0), want);
    assert_eq!(rails_on(2), want);
}

#[test]
fn a_rail_layer_without_the_named_pins_is_flp0026() {
    let mut db = design(1);
    apply_supply(&mut db, &supplies());
    apply_plan(
        &mut db,
        &[PatternParams {
            name: "r".into(),
            spec: PatternSpec::Rails {
                layer: Some("m1".into()),
                pin_layer: Some("m3".into()),
            },
        }],
        &[strategy("r", "r")],
    );
    let e = build(&db.snapshot(), &[]).unwrap_err();
    assert_eq!(code(&e), "FLP0026");
    assert!(e.message.contains("on layer `m3`"), "{}", e.message);
}

#[test]
fn a_connection_joins_parallel_rails_with_one_via_along_the_overlap() {
    let mut db = two_rails(&[connect("m1", "m2")], &[]);
    let b = build(&db.snapshot(), &["rails_m1".into(), "rails_m2".into()]).unwrap();
    // The overlap is 5000 by 200, the rule `V12` a cut of 50 at pitch 100 with the enclosures
    // (20, 10) and (10, 20): (5000 - 40 - 50) / 100 + 1 = 50 columns, (200 - 40 - 50) / 100 + 1
    // = 2 rows, the first choice of equal count.
    assert_eq!(b.new_defs.len(), 1);
    let d = &b.new_defs[0];
    assert_eq!(d.name, "V12_50x2_20_10_10_20");
    let params = d.params.as_ref().unwrap();
    assert_eq!((params.cols, params.rows), (50, 2));
    assert!(d.rects.is_empty());
    // One via per rail, in the middle of the rail.
    let mut at: Vec<Point> = b.vias.iter().map(|v| v.at).collect();
    at.sort_unstable();
    assert_eq!(
        at,
        [
            p(2500, 0),
            p(2500, 1000),
            p(2500, 2000),
            p(2500, 3000),
            p(2500, 4000)
        ]
    );
    apply_build(&mut db, &b);
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.vias, 5);
    assert_eq!(rep.crossings, 0);
    assert_eq!(rep.unconnected_vias, 0, "{rep:?}");
    // Each rail pair is one piece, and without straps nothing joins two rails: all but one pair
    // of VDD (2 rails) and of VSS (3 rails) float.
    assert_eq!(rep.floating.get("VDD"), Some(&2), "{rep:?}");
    assert_eq!(rep.floating.get("VSS"), Some(&4), "{rep:?}");
}

#[test]
fn parallel_shapes_get_no_via_without_a_connection() {
    let mut db = two_rails(&[], &[]);
    let b = build(&db.snapshot(), &["rails_m1".into(), "rails_m2".into()]).unwrap();
    assert!(b.vias.is_empty());
    apply_build(&mut db, &b);
    // Every rail is its own piece: of the four of VDD and the six of VSS one each is the grid.
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.floating.get("VDD"), Some(&3));
    assert_eq!(rep.floating.get("VSS"), Some(&5));
    assert_eq!(rep.crossings, 0);
}

#[test]
fn a_plan_with_connections_connects_only_the_listed_pairs() {
    let db = reference_like();
    let snap = db.snapshot();
    let d = &snap.design;
    let pairs = |at: Point| -> Vec<(u32, u32)> {
        let mut v: Vec<(u32, u32)> = (0..d.vias.len())
            .filter(|&i| *d.vias.at.get(i) == at)
            .filter_map(|i| {
                super::build::via_layers(d, d.libs.as_deref().unwrap(), *d.vias.via.get(i))
            })
            .collect();
        v.sort_unstable();
        v
    };
    // The crossing of the VDD strap at 500 with the rail at 1000: `m2` to `m3` only, no via
    // between `m1` and `m2` there: `m1` and `m3` are not a listed pair.
    assert_eq!(pairs(p(500, 1000)), [(2, 4)]);
    // The rail: `m1` to `m2` once along it, in its middle, and no `m2` to `m3` at x 2500 on a VSS
    // rail, whose straps are at 1200 and 3200.
    assert_eq!(pairs(p(2500, 0)), [(0, 2)]);
    // At x 2500 the VDD strap crosses the rail at 1000 where the rail via is too.
    assert_eq!(pairs(p(2500, 1000)), [(0, 2), (2, 4)]);
    let rep = check(&snap).unwrap();
    // Crossings of listed pairs only: VDD 3 straps by 2 rails, VSS 2 straps by 3 rails.
    assert_eq!(rep.crossings, 12);
    assert_eq!(rep.missing, 0, "{:?}", rep.missing_list);
    assert!(rep.clean(), "{rep:?}");
    assert_eq!(rep.vias, 5 + 12);
}

#[test]
fn a_via_array_in_the_middle_of_a_stack_stands_on_its_own_metal() {
    // `m1` rails 200 high and `m3` straps 300 wide with the array between `m1` and `m2` taller
    // than a rail would fit, and a second layer pair above: only the cuts on a wire must fit it.
    let tall = ViaArrayParams {
        name: "A12".into(),
        bottom: "m1".into(),
        top: "m2".into(),
        cut_size_um: [0.05, 0.05],
        cut_pitch_um: [0.1, 0.1],
        rows: 1,
        cols: 1,
        enclosure_bottom_um: [0.0, 0.0],
        enclosure_top_um: [0.0, 0.0],
    };
    let high = ViaArrayParams {
        name: "A23".into(),
        bottom: "m2".into(),
        top: "m3".into(),
        cut_size_um: [0.05, 0.3],
        cut_pitch_um: [0.1, 0.4],
        rows: 1,
        cols: 1,
        enclosure_bottom_um: [0.0, 0.0],
        enclosure_top_um: [0.0, 0.0],
    };
    let mut db = design(2);
    apply_supply(&mut db, &supplies());
    let (mut pats, mut strats) = two_rail_patterns();
    pats.remove(1);
    strats.remove(1);
    let data = plan(
        &db.snapshot(),
        &pats,
        &strats,
        &[connect("m1", "m3")],
        &[tall, high],
    )
    .unwrap();
    let mut t = db.begin();
    t.set_extension(Arc::new(data)).unwrap();
    let _ = t.commit("plan");
    // The cut of `A23` is 300 high against a rail of 200 on `m1`, but it lands on `m2`, which no
    // wire holds, and on the strap of `m3`, which it fits across. On the edge rails it passes the
    // end of the strap by 50: the metal of the via carries the strap on, as the reference does.
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(b.notes.is_empty(), "{:?}", b.notes);
    assert_eq!(b.vias.len(), 24);
}

#[test]
fn a_via_array_taller_than_a_rail_does_not_fit() {
    // A cut of 300 on a rail of `m2` 200 high; on the strap of `m3`, 300 wide, its 50 fit.
    let tall = ViaArrayParams {
        cut_size_um: [0.05, 0.3],
        cut_pitch_um: [0.1, 0.4],
        cols: 1,
        ..array23()
    };
    let db = two_rails(&[connect("m1", "m2"), connect("m2", "m3")], &[tall]);
    let b = build(&db.snapshot(), &[]).unwrap();
    assert_eq!(b.notes.len(), 1);
    assert_eq!(code(&b.notes[0]), "FLP0055");
    assert!(
        b.notes[0].message.starts_with("12 crossings"),
        "{}",
        b.notes[0].message
    );
    assert!(
        b.notes[0]
            .message
            .contains("do not fit the wire of 5000 by 200 DBU"),
        "{}",
        b.notes[0].message
    );
    assert_eq!(b.vias.len(), 5);
}

#[test]
fn a_via_array_is_a_fixed_via_of_its_numbers() {
    let db = reference_like();
    let snap = db.snapshot();
    let t = &snap.design.via_defs;
    let id = (0..t.len())
        .find(|&i| snap.design.name(*t.name.get(i)) == "A23")
        .unwrap();
    assert!(!*t.generated.get(id));
    let (m2, v2, m3) = (LayerId::new(2), LayerId::new(3), LayerId::new(4));
    // The cut array is 250 by 50; the lower metal grows 10 in x, the upper 20 in y.
    assert_eq!(
        **t.rects.get(id),
        [
            Shape::unmasked(m2, r(-135, -25, 135, 25)),
            Shape::unmasked(m3, r(-125, -45, 125, 45)),
            Shape::unmasked(v2, r(-125, -25, -75, 25)),
            Shape::unmasked(v2, r(-25, -25, 25, 25)),
            Shape::unmasked(v2, r(75, -25, 125, 25)),
        ]
    );
    // Written and read by the shared definition: one row per crossing, one definition.
    assert_eq!(*t.top.get(id), m3);
    assert_eq!(*t.cut.get(id), v2);
}

#[test]
fn a_via_array_that_does_not_fit_is_counted_and_reported_missing() {
    let mut narrow = two_rail_patterns();
    if let PatternSpec::Straps { width_um, .. } = &mut narrow.0[2].spec {
        *width_um = 0.1;
    }
    let mut db = design(2);
    apply_supply(&mut db, &supplies());
    let data = plan(
        &db.snapshot(),
        &narrow.0,
        &narrow.1,
        &[connect("m1", "m2"), connect("m2", "m3")],
        &[array23()],
    )
    .unwrap();
    let mut t = db.begin();
    t.set_extension(Arc::new(data)).unwrap();
    let _ = t.commit("plan");
    let b = build(&db.snapshot(), &[]).unwrap();
    assert_eq!(b.notes.len(), 1);
    assert_eq!(code(&b.notes[0]), "FLP0055");
    assert!(
        b.notes[0].message.starts_with("12 crossings"),
        "{}",
        b.notes[0].message
    );
    assert!(
        b.notes[0].message.contains(
            "via array `A23` between `m2` and `m3`: its cuts do not fit the wire of 100 by 4200 DBU"
        ),
        "{}",
        b.notes[0].message
    );
    apply_build(&mut db, &b);
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!((rep.crossings, rep.missing), (12, 12));
    assert_eq!(rep.missing_list[0], "VDD (450, 900) m2-m3");
    // Nothing joins the rail pairs and the straps: of the 7 VDD and 8 VSS shapes only one rail
    // pair is the grid.
    assert_eq!(rep.floating.get("VDD"), Some(&5));
    assert_eq!(rep.floating.get("VSS"), Some(&6));
}

#[test]
fn a_via_with_nothing_on_one_layer_is_flp0053() {
    let mut db = reference_like();
    let snap = db.snapshot();
    let top = snap.design.top.unwrap();
    let vss = super::supply::top_net(&snap.design, top, "VSS").unwrap();
    let t = &snap.design.via_defs;
    let def = (0..t.len())
        .find(|&i| snap.design.name(*t.name.get(i)) == "A23")
        .map(craft_core::id::ViaDefId::new)
        .unwrap();
    let mut x = db.begin();
    // On the VSS rail at y 0, far from every strap of VSS: the upper metal touches nothing.
    x.add_via(Via {
        mask: craft_core::mask::ViaMask::NONE,
        net: vss,
        via: ViaRef::Design(def),
        at: p(4000, 0),
        orient: Orient::N,
        kind: RouteKind::Special,
        status: RouteStatus::Fixed,
        shape: RouteShape::Stripe,
    })
    .unwrap();
    let _ = x.commit("via");
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.unconnected_vias, 1);
    assert_eq!(rep.unconnected_via_list, ["VSS m3 (4000, 0)"]);
    assert_eq!(rep.floating.get("VSS"), Some(&0));
    assert_eq!(rep.missing, 0);
    let errors = rep.errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(code(&errors[0]), "FLP0053");
    assert_eq!(
        errors[0].message,
        "1 of 18 vias of the power grid connect nothing on one of their layers, for example VSS m3 (4000, 0)"
    );
    let note = rep.listing().unwrap();
    assert_eq!(code(&note), "FLP0054");
    assert_eq!(
        note.message,
        "power grid, 1 of 18 vias unconnected; the first findings: unconnected vias: VSS m3 (4000, 0)"
    );
}

#[test]
fn vias_that_only_touch_each_other_are_flp0053_and_a_regular_via_is_not_checked() {
    let mut db = reference_like();
    let snap = db.snapshot();
    let top = snap.design.top.unwrap();
    let vss = super::supply::top_net(&snap.design, top, "VSS").unwrap();
    let t = &snap.design.via_defs;
    let def = (0..t.len())
        .find(|&i| snap.design.name(*t.name.get(i)) == "A23")
        .map(craft_core::id::ViaDefId::new)
        .unwrap();
    let via = |at: Point, kind: RouteKind| Via {
        mask: craft_core::mask::ViaMask::NONE,
        net: vss,
        via: ViaRef::Design(def),
        at,
        orient: Orient::N,
        kind,
        status: RouteStatus::Fixed,
        shape: RouteShape::Stripe,
    };
    let mut x = db.begin();
    // Two equal vias between the rows, off every wire of VSS: each touches the other on both
    // layers, and neither reaches a wire.
    x.add_via(via(p(4000, 500), RouteKind::Special)).unwrap();
    x.add_via(via(p(4000, 500), RouteKind::Special)).unwrap();
    // A via of regular wiring beside them, far from everything.
    x.add_via(Via {
        shape: RouteShape::None,
        ..via(p(2000, 500), RouteKind::Regular)
    })
    .unwrap();
    let _ = x.commit("vias");
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.unconnected_vias, 2, "{rep:?}");
    assert_eq!(
        rep.unconnected_via_list,
        ["VSS m2 (4000, 500)", "VSS m2 (4000, 500)"]
    );
    assert_eq!(rep.vias, 19);
}

#[test]
fn a_clean_check_has_no_listing() {
    let db = reference_like();
    assert_eq!(check(&db.snapshot()).unwrap().listing(), None);
}

#[test]
fn vias_join_through_their_metal_not_their_origin() {
    // Two offset vias between `m2` and `m3`: the origin of the second is off the wire of `m2`
    // but its metal touches the first via. A piece of `m3` stands on the second, and a piece of
    // `m2` under the first.
    let mut db = design(0);
    apply_supply(&mut db, &supplies());
    let snap = db.snapshot();
    let top = snap.design.top.unwrap();
    let vdd = super::supply::top_net(&snap.design, top, "VDD").unwrap();
    let seg = |layer: u32, a: Point, b: Point| craft_db::Seg {
        mask: None,
        net: vdd,
        layer: LayerId::new(layer),
        a,
        b,
        width: 100,
        ext_a: None,
        ext_b: None,
        kind: RouteKind::Special,
        status: RouteStatus::Fixed,
        shape: RouteShape::Stripe,
        form: craft_db::SegForm::Path,
    };
    let rects = vec![
        (LayerId::new(2), r(-100, -50, 100, 50)),
        (LayerId::new(4), r(-100, -50, 100, 50)),
        (LayerId::new(3), r(-25, -25, 25, 25)),
    ]
    .into_iter()
    .map(|(l, r)| craft_db::library::Shape::unmasked(l, r))
    .collect();
    let mut t = db.begin();
    let def = t
        .add_via_def(
            "x",
            LayerId::new(2),
            LayerId::new(3),
            LayerId::new(4),
            rects,
            None,
        )
        .unwrap();
    t.add_seg(seg(2, p(0, 0), p(100, 0))).unwrap();
    t.add_seg(seg(4, p(400, 0), p(800, 0))).unwrap();
    let via = |at: Point| Via {
        mask: craft_core::mask::ViaMask::NONE,
        net: vdd,
        via: ViaRef::Design(def),
        at,
        orient: Orient::N,
        kind: RouteKind::Special,
        status: RouteStatus::Fixed,
        shape: RouteShape::Stripe,
    };
    // Metal from x -100 to 300, then 200 to 600: they touch on both layers.
    t.add_via(via(p(200, 0))).unwrap();
    t.add_via(via(p(400, 0))).unwrap();
    let _ = t.commit("wires");
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.floating.get("VDD"), Some(&0), "{rep:?}");
    assert_eq!(rep.unconnected_vias, 0, "{rep:?}");
}

#[test]
fn the_build_and_the_check_are_the_same_at_any_thread_count() {
    let at = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        pool.install(|| {
            let mut db = two_rails(&[connect("m1", "m2"), connect("m2", "m3")], &[array23()]);
            let b = build(&db.snapshot(), &[]).unwrap();
            let names: Vec<String> = b.new_defs.iter().map(|d| d.name.clone()).collect();
            let vias: Vec<Point> = b.vias.iter().map(|v| v.at).collect();
            let segs = b.segs.clone();
            let record = b.data.clone();
            apply_build(&mut db, &b);
            let mut t = db.begin();
            t.place(
                craft_core::id::InstId::new(1),
                p(400, 500),
                Orient::N,
                PlaceStatus::Placed,
            )
            .unwrap();
            let _ = t.commit("off the rails");
            (names, vias, segs, record, check(&db.snapshot()).unwrap())
        })
    };
    let one = at(1);
    assert_eq!(one.4.unreached, 2);
    for n in [2, 8] {
        let other = at(n);
        assert_eq!(one.0, other.0);
        assert_eq!(one.1, other.1);
        assert_eq!(one.2, other.2);
        assert_eq!(one.3, other.3);
        assert_eq!(one.4, other.4);
    }
}

#[test]
fn removing_a_strategy_takes_its_via_arrays() {
    let mut db = reference_like();
    let p0 = remove(&db.snapshot(), &["straps".into()], None).unwrap();
    assert_eq!(p0.vias.len(), 12);
    // The definition of the array has no via left.
    assert_eq!(p0.defs.len(), 1);
    assert_eq!(p0.segs.len(), 5);
    let mut t = db.begin();
    for v in &p0.vias {
        t.delete_via(*v).unwrap();
    }
    for s in &p0.segs {
        t.delete_seg(*s).unwrap();
    }
    for d in &p0.defs {
        t.delete_via_def(*d).unwrap();
    }
    t.set_extension(Arc::new(p0.data.clone())).unwrap();
    let _ = t.commit("remove");
    // Built again it comes back the same.
    let b = build(&db.snapshot(), &["straps".into()]).unwrap();
    assert_eq!(b.new_defs.len(), 1);
    assert_eq!(b.new_defs[0].name, "A23");
    assert_eq!(b.vias.len(), 12);
}

#[test]
fn the_plan_checks_its_connections_and_via_arrays() {
    let (pats, strats) = two_rail_patterns();
    let db = {
        let mut db = design(1);
        apply_supply(&mut db, &supplies());
        db
    };
    let snap = db.snapshot();
    let bad = |c: &[ConnectParams], a: &[ViaArrayParams], s: &[StrategyParams], what: &str| {
        let e = plan(&snap, &pats, s, c, a).unwrap_err();
        assert_eq!(code(&e), "FLP0022", "{}", e.message);
        assert!(e.message.contains(what), "{} lacks {what}", e.message);
    };
    let s = &strats[..];
    bad(&[connect("m2", "m1")], &[], s, "`m1` is not above `m2`");
    bad(&[connect("m1", "m1")], &[], s, "`m1` is not above `m1`");
    bad(
        &[connect("m1", "m2"), connect("m1", "m2")],
        &[],
        s,
        "is given twice",
    );
    bad(
        &[connect("m1", "v1")],
        &[],
        s,
        "`v1` is not a routing layer",
    );
    let far = ViaArrayParams {
        top: "m3".into(),
        bottom: "m1".into(),
        ..array23()
    };
    bad(
        &[],
        &[far],
        s,
        "`m3` is not the routing layer right above `m1`",
    );
    let odd = ViaArrayParams {
        cut_size_um: [0.051, 0.05],
        ..array23()
    };
    bad(&[], &[odd], s, "has an odd extent");
    let close = ViaArrayParams {
        cut_pitch_um: [0.04, 0.1],
        ..array23()
    };
    bad(&[], &[close], s, "has a cut pitch below the cut size");
    let none = ViaArrayParams {
        cols: 0,
        ..array23()
    };
    bad(&[], &[none], s, "at least one row and column");
    let neg = ViaArrayParams {
        enclosure_top_um: [-0.01, 0.0],
        ..array23()
    };
    bad(&[], &[neg], s, "has a negative enclosure");
    bad(
        &[],
        &[
            array23(),
            ViaArrayParams {
                name: "B".into(),
                ..array23()
            },
        ],
        s,
        "is given twice",
    );
    let mut with_rule = strategy("straps", "straps");
    with_rule.via_rules = vec![ViaRuleParams {
        bottom: "m2".into(),
        top: "m3".into(),
        rule: "V23".into(),
    }];
    bad(
        &[],
        &[array23()],
        &[strats[0].clone(), strats[1].clone(), with_rule],
        "which a via rule cannot replace",
    );
    let bad_pin = [PatternParams {
        name: "r".into(),
        spec: PatternSpec::Rails {
            layer: Some("m2".into()),
            pin_layer: Some("v1".into()),
        },
    }];
    let e = plan(&snap, &bad_pin, &[strategy("r", "r")], &[], &[]).unwrap_err();
    assert_eq!(code(&e), "FLP0022");
    assert!(
        e.message.contains("`v1` is not a routing layer"),
        "{}",
        e.message
    );
}

#[test]
fn nets_of_one_strategy_that_touch_are_refused() {
    // The plan refuses a spacing of 0 for two nets (FLP0151); a record that has one is refused
    // by the build: the straps of VDD and VSS would share an edge.
    let mut db = planned(1);
    let mut data = super::data_of(&db.snapshot().design).unwrap().clone();
    for p in &mut data.patterns {
        if let PatternKind::Straps { spacing, .. } = &mut p.kind {
            *spacing = 0;
        }
    }
    let mut t = db.begin();
    t.set_extension(Arc::new(data)).unwrap();
    let _ = t.commit("zero gap");
    let e = build(&db.snapshot(), &[]).unwrap_err();
    assert_eq!(code(&e), "FLP0144");
    assert!(
        e.message.contains("strategy `straps`")
            && e.message.contains("touches a shape of net")
            && e.message.contains("of the same strategy"),
        "{}",
        e.message
    );
}

#[test]
fn a_gap_of_zero_between_nets_is_refused_by_the_plan() {
    let mut db = design(1);
    apply_supply(&mut db, &supplies());
    let mut pat = straps_pattern("v", "m2", Axis::Vertical);
    if let PatternSpec::Straps { spacing_um, .. } = &mut pat.spec {
        *spacing_um = 0.0;
    }
    let e = plan(&db.snapshot(), &[pat], &[strategy("straps", "v")], &[], &[]).unwrap_err();
    assert_eq!(code(&e), "FLP0151");
    assert_eq!(
        e.message,
        "strategy `straps` has 2 nets and pattern `v` has a spacing of 0, so the shapes of different nets touch; give a gap"
    );
}

/// Whether a cell centre `c2` and a tap centre `t2` (both doubled) serve one another: within the
/// distance and on one side of every stop (x spans).
fn serves(c2: i32, t2: i32, reach: i32, stops: &[(i32, i32)]) -> bool {
    let (a, b) = (c2.min(t2), c2.max(t2));
    (c2 - t2).abs() <= reach && !stops.iter().any(|&(s, e)| 2 * s < b && 2 * e > a)
}

#[test]
fn a_hard_blockage_that_cuts_the_rows_gets_taps_for_the_segment_it_cuts_off() {
    // The blockage from 600 to 1900 on all four rows leaves a segment of 600 on the left. The
    // first tap of every row is at 1000 or later, so they all move to the right of the
    // blockage and no tap reaches the left segment.
    let mut db = design(0);
    let mut t = db.begin();
    t.add_blockage(BlockageKind::Placement, r(600, 0, 1900, 4000), 0.0, None)
        .unwrap();
    let _ = t.commit("b");
    let plan = taps(&db, &tap_params(1.0, false));
    let stops = [(600, 1900)];
    let taps_of = |row: i32| -> Vec<i32> {
        plan.insts
            .iter()
            .filter(|i| i.at.y == row * 1000)
            .map(|i| 2 * i.at.x + 100)
            .collect()
    };
    for row in 0..4 {
        for site in 0..50 {
            let x = site * 100;
            if (600..1900).contains(&x) {
                continue;
            }
            let c2 = 2 * x + 100;
            let reached = (row.max(1) - 1..=(row + 1).min(3))
                .any(|lt| taps_of(lt).iter().any(|&t2| serves(c2, t2, 2000, &stops)));
            assert!(reached, "row {row} site at {x} has no tap in reach");
        }
    }
    // The left segment got a tap of its own.
    assert!(
        plan.insts
            .iter()
            .any(|i| i.at.y == 0 && i.at.x + 100 <= 600),
        "{:?}",
        plan.insts
    );
    assert!(plan.notes.is_empty(), "{:?}", plan.notes);
    let names: std::collections::BTreeSet<_> = plan.insts.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names.len(), plan.insts.len());
    assert_eq!(usize::try_from(plan.taps).unwrap(), plan.insts.len());
}

/// What `gap_design_in` builds.
struct Gap {
    libs: LibSet,
    /// The free space between the two blockages, x0 and x1.
    free: (i32, i32),
    /// The width of the vertical straps in um.
    width_um: f64,
    /// The layers (indexes) the two blockages cover.
    blocked: Vec<u32>,
    /// Horizontal straps on `m3` that feed the vertical ones.
    feed: bool,
    /// Where the left blockage starts: 0, or later to leave a strap that stays.
    left_from: i32,
}

/// A technology like a real one: a grid of 5 DBU, `m1` and `m2` keep 140 DBU between wires, and the via
/// rule between `m2` and `m3` takes wires of `m2` that are `v23_min` wide or wider.
fn ruled_libs(v23_min: i32) -> LibSet {
    ruled_libs_with(v23_min, Vec::new())
}

/// `ruled_libs` with more masters.
fn ruled_libs_with(v23_min: i32, extra: Vec<Master>) -> LibSet {
    use craft_db::library::{LayerRules, Spacing, SpacingRule};
    let mut rules = vec![LayerRules::default(); 5];
    for l in [0, 2] {
        rules[l].spacing = vec![Spacing {
            min: 140,
            rule: SpacingRule::Plain,
        }];
    }
    let mut v23 = rule("V23", 2, 3, 4);
    v23.layers[0].width = Some((v23_min, 100_000));
    libset_grid(extra, vec![rule("V12", 0, 1, 2), v23], rules, 5)
}

/// A design with two routing blockages that leave a gap between them, a cell of `c` in the gap
/// in two rows, and the plan of rails and vertical straps of the width on `m2` (VDD at x 500,
/// 2500, 4500 and VSS at x 500 + width + 400 on the same pitch: no strap falls into a gap from
/// 1200 to 2300).
fn gap_design_in(g: Gap) -> Db {
    let mut db = design_on(0, g.libs);
    let libs = db.snapshot().design.libs.clone().unwrap();
    let c = libs.cell("c").unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    for (i, y) in [0, 2000].into_iter().enumerate() {
        let u = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("g{i}"),
                top,
                MasterRef::LibCell(c),
            )
            .unwrap();
        t.place(u, p(g.free.0 + 100, y), Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    for &l in &g.blocked {
        for rect in [
            r(g.left_from, -200, g.free.0, 4200),
            r(g.free.1, -200, 5000, 4200),
        ] {
            t.add_blockage(BlockageKind::Routing, rect, 0.0, Some(LayerId::new(l)))
                .unwrap();
        }
    }
    let _ = t.commit("gap");
    apply_supply(&mut db, &supplies());
    let mut pat = straps_pattern("v", "m2", Axis::Vertical);
    if let PatternSpec::Straps { width_um: w, .. } = &mut pat.spec {
        *w = g.width_um;
    }
    let mut pats = vec![rails_pattern(), pat];
    let mut strats = vec![strategy("rails", "rails"), strategy("straps", "v")];
    if g.feed {
        pats.push(straps_pattern("h", "m3", Axis::Horizontal));
        strats.push(strategy("straps_h", "h"));
    }
    apply_plan(&mut db, &pats, &strats);
    db
}

/// `gap_design_in` in the plain technology, with blockages on `m1` and `m2`.
fn gap_design(gap: (i32, i32), width_um: f64) -> Db {
    gap_design_in(Gap {
        libs: libset(Vec::new()),
        free: gap,
        width_um,
        blocked: vec![0, 2],
        feed: false,
        left_from: 0,
    })
}

/// The vertical straps on `m2` of the built design: net, x, width.
fn m2_straps(db: &Db) -> Vec<(String, i32, i32)> {
    let mut v: Vec<_> = segs(db)
        .into_iter()
        .filter(|s| s.1 == 2 && s.2.x == s.3.x)
        .map(|s| (s.0, s.2.x, s.4))
        .collect();
    v.sort_unstable();
    v
}

#[test]
fn a_gap_with_no_strap_over_it_gets_a_strap_of_each_net() {
    let mut db = gap_design((1200, 2300), 0.1);
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(
        b.notes.iter().all(|n| code(n) != "FLP0169"),
        "{:?}",
        b.notes
    );
    apply_build(&mut db, &b);
    let in_gap: Vec<_> = m2_straps(&db)
        .into_iter()
        .filter(|s| (1200..=2300).contains(&s.1))
        .collect();
    let nets: Vec<&str> = in_gap.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(nets, ["VDD", "VSS"], "{in_gap:?}");
    // Full width, and clear of each other.
    assert!(in_gap.iter().all(|s| s.2 == 100), "{in_gap:?}");
    assert!((in_gap[1].1 - in_gap[0].1).abs() > 100, "{in_gap:?}");
    let rep = check(&db.snapshot()).unwrap();
    assert!(rep.clean(), "{rep:?}");
}

#[test]
fn a_repair_strap_gets_the_width_that_fits() {
    // The gap is 700 wide: two straps of 400 do not fit.
    let mut db = gap_design((1200, 1900), 0.4);
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(
        b.notes.iter().all(|n| code(n) != "FLP0169"),
        "{:?}",
        b.notes
    );
    apply_build(&mut db, &b);
    let in_gap: Vec<_> = m2_straps(&db)
        .into_iter()
        .filter(|s| (1200..=1900).contains(&s.1))
        .collect();
    assert_eq!(in_gap.len(), 2, "{in_gap:?}");
    // The group takes the widest width at which both straps fit.
    assert!(in_gap.iter().all(|s| s.2 == 200), "{in_gap:?}");
    let rep = check(&db.snapshot()).unwrap();
    assert!(rep.clean(), "{rep:?}");
}

#[test]
fn a_gap_no_group_fits_is_counted_and_its_pins_are_disjoint() {
    // 201 wide: two straps of the least width 100 with a unit of spacing on each side of the
    // group do not fit, so the nets take the place one at a time: the first gets its strap and
    // the channel of the other is counted.
    let mut db = gap_design_in(Gap {
        libs: libset(Vec::new()),
        free: (1200, 1401),
        width_um: 0.1,
        blocked: vec![0, 2],
        feed: false,
        left_from: 700,
    });
    let b = build(&db.snapshot(), &[]).unwrap();
    let note = b.notes.iter().find(|n| code(n) == "FLP0169").unwrap();
    assert!(
        note.message.starts_with(
            "1 channels of rails get no strap of the vertical layer because none fits, the first: net `VDD` on `m2` at (1200, 900) to (1401, 3100), 2 rails"
        ),
        "{}",
        note.message
    );
    apply_build(&mut db, &b);
    assert_eq!(
        m2_straps(&db)
            .iter()
            .filter(|s| (1200..=1401).contains(&s.1))
            .count(),
        1
    );
    let rep = check(&db.snapshot()).unwrap();
    assert!(!rep.clean(), "{rep:?}");
}

#[test]
fn the_nets_of_a_channel_stand_as_one_group_in_the_middle() {
    // The gap is 640 wide and `m2` keeps 140: the free space is 360, the group of two straps of
    // 100 with 140 between them takes 340, so it fits only when it is placed as one, in the
    // middle, and not one strap in the middle and the other after it.
    let mut db = gap_design_in(Gap {
        libs: ruled_libs(0),
        free: (1200, 1840),
        width_um: 0.1,
        blocked: vec![0, 2],
        feed: false,
        left_from: 0,
    });
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(
        b.notes.iter().all(|n| code(n) != "FLP0169"),
        "{:?}",
        b.notes
    );
    apply_build(&mut db, &b);
    let in_gap: Vec<_> = m2_straps(&db)
        .into_iter()
        .filter(|s| (1200..=1840).contains(&s.1))
        .collect();
    // The group of 340 in the free space from 1340 to 1700: VDD first, VSS after it.
    assert_eq!(
        in_gap,
        [("VDD".to_owned(), 1400, 100), ("VSS".to_owned(), 1640, 100)]
    );
    assert!(check(&db.snapshot()).unwrap().clean());
}

#[test]
fn the_group_gets_the_widest_width_that_fits() {
    // Free space 560 after the spacing to the blockages: two straps of 400 do not fit, two of
    // 200 with 140 between them (540) do.
    let mut db = gap_design_in(Gap {
        libs: ruled_libs(0),
        free: (1200, 2040),
        width_um: 0.4,
        blocked: vec![0, 2],
        feed: false,
        left_from: 0,
    });
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(
        b.notes.iter().all(|n| code(n) != "FLP0169"),
        "{:?}",
        b.notes
    );
    apply_build(&mut db, &b);
    let in_gap: Vec<_> = m2_straps(&db)
        .into_iter()
        .filter(|s| (1200..=2040).contains(&s.1))
        .collect();
    assert_eq!(in_gap.len(), 2, "{in_gap:?}");
    assert!(in_gap.iter().all(|s| s.2 == 200), "{in_gap:?}");
}

#[test]
fn a_strap_too_narrow_for_its_via_to_the_feed_is_not_made() {
    // The via rule between `m2` and `m3` takes wires of 180 and wider. In a gap of 640 only
    // straps of 100 fit as a group; they would join the rails but not the horizontal straps, so
    // the rails would stay without power and the channel is reported.
    let mut db = gap_design_in(Gap {
        libs: ruled_libs(180),
        free: (1200, 1840),
        width_um: 0.4,
        blocked: vec![0, 2],
        feed: true,
        left_from: 700,
    });
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(
        b.notes.iter().any(|n| code(n) == "FLP0169"),
        "{:?}",
        b.notes
    );
    apply_build(&mut db, &b);
    // One net gets a strap that the via rule takes; a strap of 100 would be dead.
    let in_gap: Vec<_> = m2_straps(&db)
        .into_iter()
        .filter(|s| (1200..=1840).contains(&s.1))
        .collect();
    assert_eq!(in_gap.len(), 1, "{in_gap:?}");
    assert!(in_gap.iter().all(|s| s.2 >= 180), "{in_gap:?}");
    // A gap of 860 (580 of free rails) takes the group at 200, which the via rule takes.
    let mut db = gap_design_in(Gap {
        libs: ruled_libs(180),
        free: (1200, 2060),
        width_um: 0.4,
        blocked: vec![0, 2],
        feed: true,
        left_from: 700,
    });
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(
        b.notes.iter().all(|n| code(n) != "FLP0169"),
        "{:?}",
        b.notes
    );
    apply_build(&mut db, &b);
    assert!(check(&db.snapshot()).unwrap().clean());
}

#[test]
fn a_rail_that_a_strap_covers_partly_with_a_via_is_served() {
    // The `m1` blockage and its spacing leave the rails from x 1540. The VSS strap of 500 at
    // x 1400 stands from 1150 to 1650 on `m2` (no blockage there) and overlaps the rails by
    // 110, enough for a via, so no repair strap is made beside it.
    let mut db = gap_design_in(Gap {
        libs: ruled_libs(0),
        free: (1400, 3000),
        width_um: 0.5,
        blocked: vec![0],
        feed: false,
        left_from: 0,
    });
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(b.notes.iter().all(|n| code(n) != "FLP0169"));
    apply_build(&mut db, &b);
    let xs: Vec<i32> = m2_straps(&db)
        .iter()
        .filter(|s| (1000..=3000).contains(&s.1))
        .map(|s| s.1)
        .collect();
    assert_eq!(xs, [2500, 1400], "{xs:?}");
}

#[test]
fn the_ends_of_a_repair_strap_are_on_the_manufacturing_grid() {
    // A blockage on `m2` from y 1913 keeps the strap 143 DBU away: 1770, off the grid of 5.
    let mut db = gap_design_in(Gap {
        libs: ruled_libs(0),
        free: (1200, 2300),
        width_um: 0.1,
        blocked: vec![0, 2],
        feed: false,
        left_from: 0,
    });
    let mut t = db.begin();
    t.add_blockage(
        BlockageKind::Routing,
        r(1300, 1913, 2200, 4200),
        0.0,
        Some(LayerId::new(2)),
    )
    .unwrap();
    let _ = t.commit("more");
    let b = build(&db.snapshot(), &[]).unwrap();
    let ends: Vec<i32> = b
        .segs
        .iter()
        .filter(|s| s.layer == LayerId::new(2) && s.a.x == s.b.x)
        .flat_map(|s| [s.a.y, s.b.y])
        .collect();
    assert!(ends.iter().any(|y| *y > 1500 && *y < 1913), "{ends:?}");
    assert!(ends.iter().all(|y| y % 5 == 0), "{ends:?}");
}

#[test]
fn a_short_piece_of_a_vertical_strap_still_runs_along_y() {
    // The strap of 400 at x 500 is cut to a piece of 300 along y over the rail at 1000: wider
    // than long, but a vertical strap, so it gets its via to the rail.
    let mut db = design(1);
    apply_supply(&mut db, &supplies());
    let mut pat = straps_pattern("v", "m2", Axis::Vertical);
    if let PatternSpec::Straps { width_um, .. } = &mut pat.spec {
        *width_um = 0.4;
    }
    apply_plan(
        &mut db,
        &[rails_pattern(), pat],
        &[strategy("rails", "rails"), strategy("straps", "v")],
    );
    let mut t = db.begin();
    for rect in [r(200, -200, 800, 850), r(200, 1150, 800, 4200)] {
        t.add_blockage(BlockageKind::Routing, rect, 0.0, Some(LayerId::new(2)))
            .unwrap();
    }
    let _ = t.commit("blockages");
    let b = build(&db.snapshot(), &[]).unwrap();
    apply_build(&mut db, &b);
    assert!(
        vias(&db)
            .iter()
            .any(|v| v.0 == "VDD" && v.1 == p(500, 1000)),
        "{:?}",
        vias(&db)
    );
    assert!(check(&db.snapshot()).unwrap().clean());
}

#[test]
fn straps_built_before_the_rails_make_no_repair_and_say_so() {
    let mut db = design(1);
    apply_supply(&mut db, &supplies());
    apply_plan(
        &mut db,
        &[rails_pattern(), straps_pattern("v", "m2", Axis::Vertical)],
        &[strategy("straps", "v"), strategy("rails", "rails")],
    );
    let b = build(&db.snapshot(), &["straps".to_owned()]).unwrap();
    let note = b.notes.iter().find(|n| code(n) == "FLP0171").unwrap();
    assert!(
        note.message
            .starts_with("strategy `straps` is built before the rails of the plan"),
        "{}",
        note.message
    );
}

#[test]
fn a_grid_with_no_unserved_rail_gets_no_repair_strap() {
    let db = built(2);
    let xs: Vec<i32> = m2_straps(&db).iter().map(|s| s.1).collect();
    assert!(
        xs.iter()
            .all(|x| [500, 1000, 2500, 3000, 4500, 5000].contains(x)),
        "{xs:?}"
    );
    let b = build(&planned(2).snapshot(), &[]).unwrap();
    assert!(b.notes.iter().all(|n| code(n) != "FLP0169"));
}

#[test]
fn the_repair_straps_are_the_same_at_any_thread_count() {
    let at = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        pool.install(|| {
            let db = gap_design((1200, 1900), 0.4);
            let b = build(&db.snapshot(), &[]).unwrap();
            (
                b.segs.clone(),
                b.vias.iter().map(|v| v.at).collect::<Vec<_>>(),
            )
        })
    };
    let one = at(1);
    for n in [2, 8] {
        assert_eq!(one, at(n));
    }
}

#[test]
fn two_shapes_of_one_macro_pin_need_no_via_where_none_fits() {
    // The pin `VDD` of the macro has a shape on `m1` and a thin one on `m2` across it: the
    // overlap is too small for a cut. The macro joins the shapes of a pin, so the crossing is
    // left out, recorded, and not counted as missing.
    let mut two = master("blk2", MasterClass::Block, 1000);
    let m2 = |rect: Rect| Shape {
        mask: None,
        layer: LayerId::new(2),
        rect,
    };
    two.pins[1].shapes = vec![m1(r(0, 900, 1000, 1100)), m2(r(480, 800, 520, 1200))];
    let mut db = design_on(0, libset(vec![two]));
    let libs = db.snapshot().design.libs.clone().unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    let m = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "m0",
            top,
            MasterRef::LibCell(libs.cell("blk2").unwrap()),
        )
        .unwrap();
    t.place(m, p(3000, 0), Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("macro");
    apply_supply(&mut db, &supplies());
    let mut mp = strategy("mp", "mp");
    mp.region_um = Some([2.0, 0.0, 5.0, 4.0]);
    apply_plan(
        &mut db,
        &[
            rails_pattern(),
            PatternParams {
                name: "mp".into(),
                spec: PatternSpec::MacroPins,
            },
        ],
        &[strategy("rails", "rails"), mp],
    );
    let b = build(&db.snapshot(), &[]).unwrap();
    assert!(
        b.notes.iter().all(|n| code(n) != "FLP0042"),
        "{:?}",
        b.notes
    );
    let left: usize = b
        .data
        .built
        .iter()
        .flatten()
        .map(|x| x.left_out.len())
        .sum();
    assert_eq!(left, 1);
    apply_build(&mut db, &b);
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!((rep.missing, rep.left_out), (0, 1), "{rep:?}");
}

#[test]
fn a_strap_piece_that_touches_nothing_of_its_net_is_not_made() {
    let mut db = planned(1);
    let mut t = db.begin();
    // The VDD strap at x 500 is cut on `m2` to a piece from 1150 to 1250: between the rails at
    // 1000 and 2000, so nothing joins it to the grid.
    for rect in [r(400, -200, 600, 1150), r(400, 1250, 600, 4200)] {
        t.add_blockage(BlockageKind::Routing, rect, 0.0, Some(LayerId::new(2)))
            .unwrap();
    }
    let _ = t.commit("blockages");
    let b = build(&db.snapshot(), &[]).unwrap();
    let note = b.notes.iter().find(|n| code(n) == "FLP0170").unwrap();
    assert_eq!(
        note.message,
        "1 strap pieces touch no shape of their net and are not made"
    );
    apply_build(&mut db, &b);
    assert!(m2_straps(&db).iter().all(|s| s.1 != 500));
    assert!(check(&db.snapshot()).unwrap().clean());
}

#[test]
fn a_strap_piece_that_meets_its_net_only_where_no_via_fits_is_not_made() {
    // The rails are built in two parts, up to x 400 and from x 2000 on. The VDD strap at x 370
    // to 470 overlaps the first part by 30 DBU only, where no cut of 50 fits; the VDD straps on
    // the second part are joined as ever.
    let mut db = design(1);
    apply_supply(&mut db, &supplies());
    let mut v = straps_pattern("v", "m2", Axis::Vertical);
    if let PatternSpec::Straps { offset_um, .. } = &mut v.spec {
        *offset_um = 0.42;
    }
    let mut left = strategy("rails", "rails");
    left.region_um = Some([0.0, 0.0, 0.4, 4.0]);
    let mut right = strategy("rails2", "rails");
    right.region_um = Some([2.0, 0.0, 5.0, 4.0]);
    apply_plan(
        &mut db,
        &[rails_pattern(), v],
        &[left, right, strategy("straps", "v")],
    );
    let b = build(&db.snapshot(), &[]).unwrap();
    let note = b.notes.iter().find(|n| code(n) == "FLP0172").unwrap();
    assert_eq!(
        note.message,
        "1 strap pieces overlap their net only where no via fits and are not made, the first: net `VDD` on `m2` from (420, -100) to (420, 4100)"
    );
    assert!(
        b.notes.iter().all(|n| code(n) != "FLP0042"),
        "{:?}",
        b.notes
    );
    apply_build(&mut db, &b);
    assert!(
        m2_straps(&db).iter().all(|s| s.1 != 420),
        "{:?}",
        m2_straps(&db)
    );
    let rep = check(&db.snapshot()).unwrap();
    assert_eq!(rep.missing, 0, "{rep:?}");
}

#[test]
fn a_stack_next_to_a_macro_pin_keeps_the_spacing_of_the_layer() {
    // Straps on `m3` over the rails on `m1`: the stack has a pad on `m2`, which no wire of the
    // grid covers. A signal pin of a macro on `m2` stands 55 DBU from the pad of the stack at
    // (500, 1000), not touching it, where `m2` keeps 140: the stack is left out and recorded.
    let mut sig = master("blk3", MasterClass::Block, 1000);
    sig.pins = vec![
        pin(
            "S",
            PinUse::Signal,
            vec![Shape {
                mask: None,
                layer: LayerId::new(2),
                rect: r(0, 900, 100, 1000),
            }],
        ),
        pin("VDD", PinUse::Power, Vec::new()),
        pin("VSS", PinUse::Ground, Vec::new()),
    ];
    sig.pins.sort_by(|a, b| a.name.cmp(&b.name));
    let mut db = design_on(1, ruled_libs_with(0, vec![sig]));
    let libs = db.snapshot().design.libs.clone().unwrap();
    let top = db.snapshot().design.top.unwrap();
    let mut t = db.begin();
    let m = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "m0",
            top,
            MasterRef::LibCell(libs.cell("blk3").unwrap()),
        )
        .unwrap();
    t.place(m, p(600, 0), Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("macro");
    apply_supply(&mut db, &supplies());
    apply_plan(
        &mut db,
        &[rails_pattern(), straps_pattern("v", "m3", Axis::Vertical)],
        &[strategy("rails", "rails"), strategy("straps", "v")],
    );
    let b = build(&db.snapshot(), &[]).unwrap();
    let note = b.notes.iter().find(|n| code(n) == "FLP0153").unwrap();
    assert!(
        note.message.starts_with("1 crossings get no stack"),
        "{}",
        note.message
    );
    apply_build(&mut db, &b);
    let at = |x: i32, y: i32| vias(&db).iter().any(|v| v.1 == p(x, y) && v.2 == 0);
    assert!(!at(500, 1000));
    // The same stack on another rail, away from the pin, is made.
    assert!(at(500, 3000));
    assert_eq!(check(&db.snapshot()).unwrap().left_out, 1);
}
