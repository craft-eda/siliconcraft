use std::cell::Cell;
use std::sync::Arc;

use craft_core::geom::Point;
use craft_core::id::{NetId, PinId};
use craft_db::{RcNet, RcNode};
use craft_rcx_rules::{Expect, MetalGeom};
use sc_grid::rates::{LayerOcc, LayerRate, RateField};
use sc_grid::tiles::TileGrid;
use sc_steiner::{Lut, SteinerKnobs};

use super::*;
use crate::wire::NetPin;
use crate::wire::unit_rc::{NO_VIA, UnitRc};

const SKY130HD: &[u8] = include_bytes!("../../../craft-rcx-rules/data/sky130hd-rcx_patterns.rules");

fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// Two layers (horizontal, vertical) on a grid of 3 by 3 tiles of 10 um.
fn field() -> Arc<RateField> {
    let (res, _) = craft_rcx_rules::read(SKY130HD, "rcx_patterns.rules").unwrap();
    let g = |wire, p, h| MetalGeom {
        width_um: wire,
        pitch_um: p,
        horizontal: h,
    };
    let ev = Expect::new(
        &res,
        &[
            g(0.17, 0.46, false),
            g(0.14, 0.34, true),
            g(0.14, 0.46, false),
            g(0.30, 0.68, true),
            g(0.30, 0.92, false),
            g(1.6, 3.4, true),
        ],
    );
    let edges: Vec<i32> = (0..=3).map(|i| i * 10_000).collect();
    let grid = TileGrid::from_edges(&edges, &edges).unwrap();
    let layers = vec![
        LayerRate {
            metal: 2,
            width_um: 0.14,
            r_kohm_per_um: 0.001,
            via_up_kohm: 0.01,
            via_down_kohm: 0.02,
            via_c: sc_grid::rates::ViaCap::default(),
        },
        LayerRate {
            metal: 3,
            width_um: 0.14,
            r_kohm_per_um: 0.002,
            via_up_kohm: 0.0,
            via_down_kohm: 0.0,
            via_c: sc_grid::rates::ViaCap::default(),
        },
    ];
    let tiles = grid.len();
    let occ: Vec<LayerOcc> = (0..2)
        .map(|_| LayerOcc {
            signal: vec![1.0; tiles],
            supply: vec![0.0; tiles],
            tracks: vec![10.0; tiles],
        })
        .collect();
    Arc::new(RateField::build(&grid, &ev, &layers, &occ, &[]))
}

fn net_rc(a: (i32, i32), bx: (i32, i32)) -> RcNet {
    let node = |k: u32, p: (i32, i32)| RcNode {
        pin: Some(PinId::new(k)),
        at: pt(p.0, p.1),
        layer: None,
    };
    RcNet {
        nodes: vec![node(0, a), node(1, bx)],
        res: vec![(0, 1, 2.0)],
        gnd: vec![1.0, 3.0],
        couple: Vec::new(),
    }
}

fn spec(at: [(i32, i32); 2], cap: f64, clock: bool) -> NetSpec {
    NetSpec {
        name: "n".to_owned(),
        pins: at
            .iter()
            .enumerate()
            .map(|(k, &(x, y))| NetPin {
                at: Some(pt(x, y)),
                id: u32::try_from(k).unwrap(),
                name: format!("p{k}"),
                port: false,
            })
            .collect(),
        sink_caps: [vec![cap], vec![cap]],
        clock_unit: clock,
        buffered_ok: false,
        drive: 0,
        stored: None,
    }
}

/// A table with the network of net 0 for pins at (1, 1) um and (9, 1) um.
fn table(clock: bool) -> TableWire {
    TableWire::new(
        field(),
        [0, 1],
        clock,
        vec![Some(Arc::new(net_rc((1_000, 1_000), (9_000, 1_000))))],
    )
}

fn close(a: f64, bx: f64) -> bool {
    (a - bx).abs() < 1e-9
}

#[test]
fn a_tree_edge_is_priced_by_its_tiles_on_the_lowest_layers() {
    let tab = table(false);
    let fld = field();
    let (res, cap) = tab.edge(pt(1_000, 1_000), pt(4_000, 5_000));
    // 3 um across on the horizontal layer and 4 um up on the vertical one, each with its width
    // added at the ends, all inside tile 0.
    assert!(
        close(res, (3.0 + 0.14) * 0.001 + (4.0 + 0.14) * 0.002),
        "{res}"
    );
    assert!(
        close(
            cap,
            (3.0 + 0.14) * fld.c_per_um(0, 0) + (4.0 + 0.14) * fld.c_per_um(1, 0)
        ),
        "{cap}"
    );
    // A straight edge has one part only.
    let (res, _) = tab.edge(pt(1_000, 1_000), pt(1_000, 5_000));
    assert!(close(res, (4.0 + 0.14) * 0.002), "{res}");
}

#[test]
fn the_tree_unit_has_the_stacks_and_no_rate() {
    let un = table(false).tree_unit();
    assert_eq!((un.h, un.v), ((0.0, 0.0), (0.0, 0.0)));
    // The stack of a pin to the horizontal layer is the cut below the first layer, to the
    // vertical one the cut between the layers as well; a bend is the cut between them.
    assert!(close(un.via.pin[0], 0.02), "{:?}", un.via);
    assert!(close(un.via.pin[1], 0.03), "{:?}", un.via);
    assert!(close(un.via.bend, 0.01), "{:?}", un.via);
}

#[test]
fn the_rate_of_a_wire_with_no_place_is_the_mean_of_the_tiles() {
    let tab = table(false);
    let fld = field();
    let mean = tab.mean_unit(None);
    assert!(
        close(mean.h.1, fld.c_per_um(0, 0)) && close(mean.v.1, fld.c_per_um(1, 0)),
        "{mean:?}"
    );
    assert!(close(mean.h.0, 0.001) && close(mean.v.0, 0.002));
    // Over a box inside one tile it is the rate of the tile.
    let bx = Rect {
        lo: pt(1_000, 1_000),
        hi: pt(2_000, 2_000),
    };
    assert_eq!(tab.mean_unit(Some(bx)), mean);
}

fn env<'a>(
    unit: &'a UnitRc,
    clock: &'a Result<UnitRc, Diagnostic>,
    table: Option<&'a TableWire>,
    lut: &'a Lut,
) -> ParaEnv<'a> {
    ParaEnv {
        unit,
        clock_unit: clock,
        dbu_per_um: 1000.0,
        knobs: SteinerKnobs::new(0, 0.3),
        c_table: None,
        detour: None,
        density: None,
        table,
        lut,
    }
}

fn unit() -> UnitRc {
    UnitRc {
        h: (0.5, 0.5),
        v: (0.5, 0.5),
        via: NO_VIA,
        sink_c: 0.0,
    }
}

#[test]
fn a_net_with_an_estimated_network_takes_it_and_is_marked_estimated_not_stored() {
    let tab = table(false);
    let (un, cl) = (unit(), Ok(unit()));
    let lut = Lut::load().unwrap();
    let ev = env(&un, &cl, Some(&tab), lut);
    let sp = spec([(1_000, 1_000), (9_000, 1_000)], 5.0, false);
    let used = Cell::new(false);
    let (wire, _) = table_or(&ev, NetId::new(0), &sp, || {
        used.set(true);
        wire_of_spec(&ev, &sp)
    })
    .unwrap();
    assert!(!used.get(), "the estimate was asked for");
    assert_eq!(wire.rc, RcState::Estimated);
    // The capacitance of the network (1 + 3) and the pin.
    for rf in crate::Rf::ALL {
        assert!(
            close(wire.pi[rf.idx()].total(), 9.0),
            "{}",
            wire.pi[rf.idx()].total()
        );
    }
}

#[test]
fn a_moved_pin_drops_the_network_and_the_net_takes_the_tree_priced_by_the_tiles() {
    let tab = table(false);
    let (un, cl) = (unit(), Ok(unit()));
    let lut = Lut::load().unwrap();
    let ev = env(&un, &cl, Some(&tab), lut);
    let sp = spec([(1_000, 1_000), (9_500, 1_000)], 5.0, false);
    assert!(tab.network(NetId::new(0), &sp.pins).is_none());
    let used = Cell::new(false);
    let (wire, _) = table_or(&ev, NetId::new(0), &sp, || {
        used.set(true);
        wire_of_spec(&ev, &sp)
    })
    .unwrap();
    assert!(used.get());
    // The wire of one horizontal edge of 8.5 um, from the tiles of the field, and the pin.
    let (_, cap) = tab.edge(pt(1_000, 1_000), pt(9_500, 1_000));
    assert!(
        close(wire.pi[0].total(), cap + 5.0),
        "{}",
        wire.pi[0].total()
    );
}

#[test]
fn a_pin_the_network_does_not_have_or_an_extra_pin_drops_it() {
    let tab = table(false);
    let mut sp = spec([(1_000, 1_000), (9_000, 1_000)], 5.0, false);
    assert!(tab.network(NetId::new(0), &sp.pins).is_some());
    // Another pin ID at the place of the second.
    sp.pins[1].id = 7;
    assert!(tab.network(NetId::new(0), &sp.pins).is_none());
    // A third pin the network was not made for.
    let mut sp = spec([(1_000, 1_000), (9_000, 1_000)], 5.0, false);
    sp.pins.push(NetPin {
        at: Some(pt(2_000, 2_000)),
        id: 2,
        name: "p2".into(),
        port: false,
    });
    assert!(tab.network(NetId::new(0), &sp.pins).is_none());
    // A net the table has no network for.
    assert!(tab.network(NetId::new(1), &sp.pins).is_none());
}

#[test]
fn an_extracted_network_wins_over_the_estimated_one_and_stays_stored() {
    let tab = table(false);
    let (un, cl) = (unit(), Ok(unit()));
    let lut = Lut::load().unwrap();
    let ev = env(&un, &cl, Some(&tab), lut);
    let mut sp = spec([(1_000, 1_000), (9_000, 1_000)], 5.0, false);
    let mut extracted = net_rc((1_000, 1_000), (9_000, 1_000));
    extracted.gnd = vec![10.0, 20.0];
    sp.stored = Some(Arc::new(extracted));
    let (wire, _) = table_or(&ev, NetId::new(0), &sp, || wire_of_spec(&ev, &sp)).unwrap();
    assert_eq!(wire.rc, RcState::Stored);
    assert!(close(wire.pi[0].total(), 35.0), "{}", wire.pi[0].total());
}

#[test]
fn a_clock_net_takes_the_table_only_when_asked() {
    let (un, cl) = (unit(), Ok(unit()));
    let lut = Lut::load().unwrap();
    let sp = spec([(1_000, 1_000), (9_000, 1_000)], 5.0, true);
    for (clock, estimate_asked) in [(false, true), (true, false)] {
        let tab = table(clock);
        let ev = env(&un, &cl, Some(&tab), lut);
        let used = Cell::new(false);
        table_or(&ev, NetId::new(0), &sp, || {
            used.set(true);
            wire_of_spec(&ev, &sp)
        })
        .unwrap();
        assert_eq!(used.get(), estimate_asked, "table clock = {clock}");
    }
}

#[test]
fn a_table_is_the_same_only_as_itself() {
    let (a, bx) = (table(false), table(false));
    assert!(a == a && a != bx);
}

#[test]
fn without_a_table_the_tree_is_that_of_the_unit_rc() {
    let (un, cl) = (unit(), Ok(unit()));
    let lut = Lut::load().unwrap();
    let ev = env(&un, &cl, None, lut);
    let sp = spec([(1_000, 1_000), (9_000, 1_000)], 5.0, false);
    let (wire, _) = wire_of_spec(&ev, &sp).unwrap();
    // 8 um at 0.5 fF per um and the pin.
    assert!(
        close(wire.pi[0].total(), 4.0 + 5.0),
        "{}",
        wire.pi[0].total()
    );
}

#[test]
fn the_planning_rate_is_the_mean_over_the_layers_the_route_uses_by_their_length() {
    let tab = table(false);
    let fld = field();
    let lowest = tab.mean_unit(None);
    // A mix that gives the horizontal direction layer 0 only is the lowest layers' rate.
    let mixed = table(false).with_layer_mix(vec![(0, true, 3.0), (1, false, 5.0)]);
    assert_eq!(mixed.mean_unit(None), lowest);
    // A mix that names the vertical layer for the horizontal direction takes its rates there:
    // 1 part on layer 0 and 3 on layer 1 (both as horizontal) is the weighted mean of the two.
    let both = table(false).with_layer_mix(vec![(0, true, 1.0), (1, true, 3.0)]);
    let m = both.mean_unit(None);
    let want_c = 0.25 * fld.c_per_um(0, 0) + 0.75 * fld.c_per_um(1, 0);
    assert!(close(m.h.1, want_c), "{} against {want_c}", m.h.1);
    assert!(close(m.h.0, 0.25 * 0.001 + 0.75 * 0.002), "{:?}", m.h);
    // The vertical direction has no layer in the mix: the lowest vertical layer.
    assert_eq!(m.v, lowest.v);
}
