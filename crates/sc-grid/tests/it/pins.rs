//! The pin shapes of placed instances take tracks like obstructions do, supply pins included, on
//! the layers of the step only (the reference global router applies every pin shape of every
//! instance as an obstruction adjustment).

#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{FootprintId, InstId, LayerId, LibCellId, SiteId};
use craft_db::library::{
    DelayKind, DesignRules, Direction, Footprint, Layer, LayerKind, Library, Master, MasterClass,
    MasterPin, PinDirection, PinUse, RouteRules, Shape, Thresholds,
};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus};
use sc_grid::capacity::{CapacityMap, LayerInput, TRACK_FRAC_BITS};
use sc_grid::layers::{CellObs, blockers, routing_layers};
use sc_grid::tiles::TileGrid;

fn layer(name: &str, direction: Direction, pitch: i32, width: i32) -> Layer {
    Layer {
        masks: None,
        name: name.into(),
        kind: LayerKind::Routing,
        direction: Some(direction),
        pitch: Point { x: pitch, y: pitch },
        offset: Point {
            x: pitch / 2,
            y: pitch / 2,
        },
        width,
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
        thresholds: craft_db::library::PinThresholds::default(),
        shapes,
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

fn master(name: &str, size: i32, pins: Vec<MasterPin>) -> Master {
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class: MasterClass::Block,
        size: Point { x: size, y: size },
        site: Some(SiteId::new(0)),
        symmetry: craft_db::library::Symmetry::default(),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: vec![],
        seq: None,
        arcs: vec![],
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
    }
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
}

/// Layers met1 (horizontal, pitch 400), met4 (vertical, pitch 1000) and met5 (horizontal,
/// pitch 1000); the macro `RAM` has a supply pin on met4 and one on met5, the cell `STD` a
/// signal pin on met1.
fn libs() -> LibSet {
    let on = |l: u32, r: Rect| Shape {
        mask: None,
        layer: LayerId::new(l),
        rect: r,
    };
    let ram = master(
        "RAM",
        10_000,
        vec![
            pin(
                "VGND",
                PinUse::Ground,
                vec![on(1, rect(8000, 0, 9740, 10_000))],
            ),
            pin(
                "VPWR",
                PinUse::Power,
                vec![on(2, rect(0, 4000, 10_000, 5740))],
            ),
        ],
    );
    let std = master(
        "STD",
        2000,
        vec![pin(
            "A",
            PinUse::Signal,
            vec![on(0, rect(0, 800, 2000, 1000))],
        )],
    );
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: RouteRules::default(),
        name: "t".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 1,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: vec![
            layer("met1", Direction::Horizontal, 400, 140),
            layer("met4", Direction::Vertical, 1000, 300),
            layer("met5", Direction::Horizontal, 1000, 300),
        ],
        sites: vec![craft_db::library::Site {
            name: "core".into(),
            class: craft_db::library::SiteClass::Core,
            size: Point { x: 460, y: 2720 },
            symmetry: craft_db::library::Symmetry::default(),
        }],
        masters: vec![ram, std],
        families: Vec::new(),
        footprints: vec![Footprint {
            members: vec![LibCellId::new(0), LibCellId::new(1)],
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

/// A design with `RAM` at the origin and `STD` at (12000, 0), both placed.
fn design(l: &LibSet) -> craft_db::Design {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(l.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    for (name, cell, x) in [("ram", 0, 0), ("std", 1, 12_000)] {
        let i = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                name,
                top,
                MasterRef::LibCell(LibCellId::new(cell)),
            )
            .unwrap();
        t.place(i, Point { x, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let _ = t.commit("insts");
    db.snapshot().design.clone()
}

/// The free tracks (in 1/256) of the tiles 0 and 1 of every layer from `min` to `max`, over a
/// 20000 by 20000 area cut in tiles of 10000.
fn free(d: &craft_db::Design, l: &LibSet, min: &str, max: &str) -> Vec<[u32; 2]> {
    let area = rect(0, 0, 20_000, 20_000);
    let (rl, _) = routing_layers(d, l, area, min, max).unwrap();
    let ids: Vec<LayerId> = rl.iter().map(|r| r.id).collect();
    let b = blockers(d, l, &ids).unwrap();
    let inputs: Vec<LayerInput<'_>> = rl
        .iter()
        .enumerate()
        .map(|(k, r)| LayerInput {
            id: r.id,
            tracks: &r.tracks,
            shapes: &b.shapes[k],
            pads: &b.pads[k],
        })
        .collect();
    let grid = TileGrid::new(area, 10_000, 10_000).unwrap();
    let c = CapacityMap::build(&grid, &inputs).unwrap();
    (0..rl.len())
        .map(|k| [c.tracks(k, 0), c.tracks(k, 1)])
        .collect()
}

const ONE: u32 = 1 << TRACK_FRAC_BITS;

#[test]
fn a_macro_supply_pin_takes_the_tracks_it_covers() {
    // met4 tracks at 500, 1500, ...; the pin x 8000..9740 grown by 1000 - 150 holds 7500, 8500
    // and 9500 (tile 0) and 10500 (tile 1) strictly inside: tile 0 keeps 7 of 10 tracks over
    // the full height of the macro, tile 1 keeps 9 of 10 (the pin spans its height 0..10000).
    let l = libs();
    let d = design(&l);
    let f = free(&d, &l, "met4", "met4");
    assert_eq!(f[0], [7 * ONE, 9 * ONE], "{f:?}");
}

#[test]
fn a_standard_cell_pin_takes_the_tracks_of_its_layer() {
    // met1 tracks at 200, 600, ...; the pin y 800..1000 grown by 400 - 70 = 330 holds the
    // tracks 600 and 1000 strictly inside, over x 11670..14330 (2660 of the 10000 of tile 1):
    // 2 * 0.266 of a track off the 25 of tile 1. Tile 0 has no pin.
    let l = libs();
    let d = design(&l);
    let f = free(&d, &l, "met1", "met1");
    assert_eq!(f[0][0], 25 * ONE, "{f:?}");
    assert_eq!(f[0][1], 6263, "{f:?}");
}

#[test]
fn a_pin_outside_the_layer_range_blocks_nothing() {
    let l = libs();
    let d = design(&l);
    // The met5 supply pin is outside the range met1 to met4.
    let ids: Vec<LayerId> = (0..2).map(LayerId::new).collect();
    let b = blockers(&d, &l, &ids).unwrap();
    assert_eq!(b.shapes.len(), 2);
    assert_eq!(b.shapes[0], [rect(12_000, 800, 14_000, 1000)]);
    assert_eq!(b.shapes[1], [rect(8000, 0, 9740, 10_000)]);
    // With met5 in the range it is a shape.
    let ids: Vec<LayerId> = (0..3).map(LayerId::new).collect();
    let b = blockers(&d, &l, &ids).unwrap();
    assert_eq!(b.shapes[2], [rect(0, 4000, 10_000, 5740)]);
}

#[test]
fn the_obstructions_of_the_cells_carry_the_pins_too() {
    let l = libs();
    let d = design(&l);
    let ids: Vec<LayerId> = (0..3).map(LayerId::new).collect();
    let places = [
        (InstId::new(0), Point { x: 0, y: 0 }, Orient::N),
        (InstId::new(1), Point { x: 12_000, y: 0 }, Orient::N),
    ];
    let s = CellObs::new(&d, &l, &ids).shapes(&places).unwrap();
    assert_eq!(s[0], [rect(12_000, 800, 14_000, 1000)]);
    assert_eq!(s[1], [rect(8000, 0, 9740, 10_000)]);
    assert_eq!(s[2], [rect(0, 4000, 10_000, 5740)]);
}
