//! Unit tests of the track assignment on hand-made strips: the iroutes of the guides, the terms
//! of the cost, the order of the queue and the repair of iteration 1.
//!
//! The die is 4 `GCell`s of 2000 DBU with a track every 200 from 100 on every layer (10 per
//! `GCell`), `m1` and `m3` horizontal, `m2` vertical, width 100; `m1` has a spacing of 250.

use craft_core::geom::Point;
use craft_db::library::{Direction, Layer, LayerKind, LayerRules, Spacing, SpacingRule};
use sc_drc::shape::rect;
use sc_drc::{Class, Owner, Scope, Shape, Store, Tech};

use super::assign::Worker;
use super::cost::{Bx, Kind};
use super::iroute::{IVia, Iroute, make_iroutes};
use super::{NONE, Shared, State, strips_of};
use crate::access::{AccessVia, Piece};
use crate::detailed::prep::{NetGuide, guide_of};
use crate::detailed::{
    DetailedInput, DetailedLayer, DetailedNet, DetailedOptions, Terminal, choose_vias, kit_of,
};

fn lib_layers() -> Vec<Layer> {
    let l = |name: &str, kind, direction| Layer {
        masks: None,
        name: name.to_owned(),
        kind,
        direction,
        pitch: Point { x: 200, y: 200 },
        offset: Point { x: 0, y: 0 },
        width: 100,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    };
    vec![
        l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
        l("v1", LayerKind::Cut, None),
        l("m2", LayerKind::Routing, Some(Direction::Vertical)),
        l("v2", LayerKind::Cut, None),
        l("m3", LayerKind::Routing, Some(Direction::Horizontal)),
    ]
}

fn via(name: &str, bottom: u16, cut: u16, top: u16) -> AccessVia {
    let p = |layer, r| Piece { layer, rect: r };
    AccessVia {
        name: name.to_owned(),
        default: true,
        generated: false,
        bottom,
        cut,
        top,
        pieces: vec![
            p(bottom, rect(-50, -50, 50, 50)),
            p(cut, rect(-30, -30, 30, 30)),
            p(top, rect(-50, -50, 50, 50)),
        ],
    }
}

pub(super) fn input(side: i32, nets: Vec<DetailedNet>) -> DetailedInput {
    let bounds: Vec<i32> = (0..=side).map(|k| k * 2000).collect();
    let tracks: Vec<i32> = (0..side * 10).map(|k| 100 + k * 200).collect();
    let layer = |lib: u16, horizontal| DetailedLayer {
        lib,
        horizontal,
        width: 100,
        tracks: tracks.clone(),
    };
    DetailedInput {
        held: crate::detailed::held::Held::default(),
        xs: bounds.clone(),
        ys: bounds,
        layers: vec![layer(0, true), layer(2, false), layer(4, true)],
        pin_layers: Vec::new(),
        vias: vec![via("v12", 0, 1, 2), via("v23", 2, 3, 4)],
        nets,
        masks: crate::masks::WireMasks::default(),
    }
}

pub(super) fn options() -> DetailedOptions {
    DetailedOptions {
        outside_guide: 1,
        wrong_way_factor: 0,
        access_points: true,
        access_cost: 0,
        repair_access: false,
        stall: crate::detailed::stall::StallRule::OFF,
        iterations: 0,
    }
}

pub(super) fn tech() -> Tech {
    let mut rules = vec![LayerRules::default(); 5];
    rules[0].spacing.push(Spacing {
        min: 250,
        rule: SpacingRule::Plain,
    });
    Tech::new(&lib_layers(), &rules, 1000, 1).0
}

fn net(
    id: u32,
    wires: Vec<(u8, u16, u16, u16)>,
    vias: Vec<(u8, u16, u16)>,
    at: &[(i32, i32)],
) -> DetailedNet {
    DetailedNet {
        id,
        terminals: at
            .iter()
            .map(|&(x, y)| Terminal {
                at: Point { x, y },
                layer: 0,
                via: None,
            })
            .collect(),
        alts: Vec::new(),
        pin_metal: Vec::new(),
        wires,
        vias,
        class: crate::detailed::NetClass::default(),
        via_only: Vec::new(),
    }
}

fn fixed(layer: u16, owner: Owner, class: Class, r: (i32, i32, i32, i32)) -> Shape {
    Shape {
        layer,
        owner,
        rect: rect(r.0, r.1, r.2, r.3),
        class,
        mask: None,
    }
}

/// Runs `f` on the tables of `nets` with the fixed shapes `shapes`.
fn with_shared<R>(
    nets: Vec<DetailedNet>,
    shapes: Vec<Shape>,
    clock: &[bool],
    f: impl FnOnce(&Shared<'_>, &mut State) -> R,
) -> R {
    with_shared_of(tech(), nets, shapes, clock, f)
}

/// [`with_shared`] on the technology `t`.
fn with_shared_of<R>(
    t: Tech,
    nets: Vec<DetailedNet>,
    shapes: Vec<Shape>,
    clock: &[bool],
    f: impl FnOnce(&Shared<'_>, &mut State) -> R,
) -> R {
    let input = input(4, nets);
    let store = Store::build(t, shapes, Scope::Routed).unwrap();
    let pairs = choose_vias(&input, store.tech()).unwrap();
    let kit = kit_of(&input, pairs, store.tech(), &options(), &mut Vec::new()).unwrap();
    let ng: Vec<NetGuide> = input.nets.iter().map(|n| guide_of(&kit, n)).collect();
    let sh = Shared::new(&kit, &input, &ng, &store, clock).unwrap();
    let g = sh.guides.all.len();
    let mut st = State {
        track: vec![NONE; g],
        span: vec![(0, 0); g],
        dropped: vec![false; g],
    };
    f(&sh, &mut st)
}

fn ir(guide: u32, net: u32, layer: u8, span: (i32, i32), track: i32) -> Iroute {
    Iroute {
        guide,
        net,
        layer,
        ext: false,
        b: span.0,
        e: span.1,
        track,
        vias: Vec::new(),
        next_dir: 0,
        pin: None,
        cost: 0,
        assigned: 0,
        queued: None,
        clock: false,
    }
}

/// Two nets with one wire each on `m1`, row 0, cells 0 and 1.
fn pair() -> Vec<DetailedNet> {
    vec![
        net(0, vec![(0, 0, 0, 1)], vec![], &[]),
        net(1, vec![(0, 0, 0, 1)], vec![], &[]),
    ]
}

#[test]
fn an_iroute_spans_its_guide_and_follows_the_tracks_of_the_neighbour_once_it_has_one() {
    // A wire on m1 in row 1 from cell 0 to 2, a wire on m2 in column 2 from row 1 to 3, a via at
    // cell (2, 1).
    let nets = vec![net(
        0,
        vec![(0, 1, 0, 2), (1, 2, 1, 3)],
        vec![(0, 2, 1)],
        &[],
    )];
    with_shared(nets, Vec::new(), &[], |sh, st| {
        let strips = strips_of(sh, true);
        assert_eq!(strips.len(), 1);
        let irs = make_iroutes(sh, st, &strips[0], 0);
        assert_eq!(irs.len(), 1);
        let a = &irs[0];
        // The centres of the end cells; the via lies at the centre of the neighbour's column.
        assert_eq!((a.layer, a.b, a.e), (0, 1000, 5000));
        assert_eq!(
            a.vias,
            [IVia {
                up: true,
                along: 5000
            }]
        );
        // The net goes on towards higher y at the end of the wire.
        assert_eq!(a.next_dir, 1);
        assert_eq!(a.pin, None);
        // The neighbour has a track: the wire reaches it and the via moves there.
        let m2 = sh.guides.all.iter().position(|g| g.layer == 1).unwrap();
        st.track[m2] = 4100;
        let irs = make_iroutes(sh, st, &strips[0], 0);
        assert_eq!((irs[0].b, irs[0].e), (1000, 4100));
        assert_eq!(
            irs[0].vias,
            [IVia {
                up: true,
                along: 4100
            }]
        );
    });
}

#[test]
fn a_one_cell_guide_under_a_pin_is_a_point_at_the_pin_with_its_coordinate_across() {
    // A pin on m1 at (300, 2150), a via up to a wire on m2 in column 0 from row 1 to 2.
    let nets = vec![net(0, vec![(1, 0, 1, 2)], vec![(0, 0, 1)], &[(300, 2150)])];
    with_shared(nets, Vec::new(), &[], |sh, st| {
        let strips = strips_of(sh, true);
        let irs = make_iroutes(sh, st, &strips[0], 0);
        assert_eq!(irs.len(), 1);
        let a = &irs[0];
        assert_eq!((a.b, a.e, a.pin, a.next_dir), (300, 300, Some(2150), 0));
        assert_eq!(
            a.vias,
            [IVia {
                up: true,
                along: 300
            }]
        );
    });
}

#[test]
fn a_guide_outside_the_strip_is_an_ext_iroute_only_with_a_track() {
    // Rows 0 and 3 of a die of 4 rows; the strip is cut at 50 rows, so build one of two rows by
    // hand and look at row 2 from it.
    let nets = vec![net(0, vec![(0, 2, 0, 1)], vec![], &[])];
    with_shared(nets, Vec::new(), &[], |sh, st| {
        let mut strip = strips_of(sh, true).remove(0);
        // Rows 0 and 1 only; the extended box reaches half a GCell into row 2.
        strip.route.y1 = 4000;
        strip.ext = strip.route.bloat(1000);
        assert!(make_iroutes(sh, st, &strip, 1).is_empty());
        st.track[0] = 4500;
        let irs = make_iroutes(sh, st, &strip, 1);
        assert_eq!(irs.len(), 1);
        assert!(irs[0].ext);
        assert_eq!(irs[0].track, 4500);
    });
}

#[test]
fn the_direction_cost_is_the_distance_to_the_side_the_net_goes_on_towards() {
    with_shared(pair(), Vec::new(), &[], |sh, st| {
        let strips = strips_of(sh, true);
        let mut a = ir(0, 0, 0, (1000, 3000), 0);
        a.next_dir = 2;
        let w = Worker::build(sh, &strips[0], 0, vec![a]);
        // The end cell is row 0: [0, 2000]; two wires continue upwards.
        assert_eq!(w.get_cost(0, 100), (2 * 1900, 0));
        assert_eq!(w.get_cost(0, 1900), (2 * 100, 0));
        let _ = st;
    });
}

#[test]
fn the_pin_cost_is_four_pitches_and_the_distance_off_the_pin() {
    with_shared(pair(), Vec::new(), &[], |sh, _| {
        let strips = strips_of(sh, true);
        let mut a = ir(0, 0, 0, (1000, 3000), 0);
        a.pin = Some(1150);
        let w = Worker::build(sh, &strips[0], 0, vec![a]);
        assert_eq!(w.get_cost(0, 1300).0, 4 * 200 + 150);
        assert_eq!(w.get_cost(0, 1100).0, 4 * 200 + 50);
        // A pin on a track costs nothing.
        let mut b = ir(0, 0, 0, (1000, 3000), 0);
        b.pin = Some(1100);
        let w = Worker::build(sh, &strips[0], 0, vec![b]);
        assert_eq!(w.get_cost(0, 1100).0, 0);
    });
}

/// A worker with iroute 0 of net 1 on `track` and another iroute of net `other` placed at 1100.
fn placed(w: &mut Worker<'_>, id: usize, track: i32) {
    w.irs[id].track = track;
    for k in 0..=w.irs[id].vias.len() {
        w.shape(id, k, true);
        w.mod_cost(id, k, true, None);
    }
}

#[test]
fn the_overlap_cost_is_the_length_of_the_overlap_with_a_wire_of_another_net() {
    with_shared(pair(), Vec::new(), &[], |sh, _| {
        let strips = strips_of(sh, true);
        let a = ir(0, 0, 0, (1000, 3000), 0);
        let b = ir(1, 1, 0, (1000, 3000), 0);
        let mut w = Worker::build(sh, &strips[0], 0, vec![a, b]);
        placed(&mut w, 0, 1100);
        // On the track and on the next one the wire of the other net blocks 2001 DBU of the
        // span (the spacing 250 reaches 249 DBU past the ends, over the half-width).
        assert_eq!(w.get_cost(1, 1100), (100, 2001));
        assert_eq!(w.get_cost(1, 900), (100, 2001));
        // Two tracks away the spacing is kept.
        assert_eq!(w.get_cost(1, 700), (0, 0));
        // Iteration 1 weights the overlap by 32.
        let w = Worker::build(
            sh,
            &strips[0],
            1,
            vec![
                ir(0, 0, 0, (1000, 3000), 1100),
                ir(1, 1, 0, (1000, 3000), 700),
            ],
        );
        assert_eq!(w.get_cost(1, 1100), (32 * 2001, 2001));
    });
}

#[test]
fn a_wire_of_the_same_net_is_no_overlap_and_lowers_the_cost_by_the_alignment() {
    // Two iroutes of one net, the second dear to the side by 1300 at track 700.
    with_shared(pair(), Vec::new(), &[], |sh, _| {
        let strips = strips_of(sh, true);
        let a = ir(0, 0, 0, (1000, 3000), 0);
        let mut b = ir(0, 0, 0, (1000, 3000), 0);
        b.next_dir = 1;
        let mut w = Worker::build(sh, &strips[0], 0, vec![a, b]);
        assert_eq!(w.get_cost(1, 700), (1300, 0));
        placed(&mut w, 0, 700);
        // Four pitches and a pitch less.
        assert_eq!(w.get_cost(1, 700), (1300 - (4 * 200 + 200), 0));
    });
}

#[test]
fn a_fixed_obstruction_blocks_the_tracks_it_bloats_onto() {
    // An obstruction on m1 at y 1050..1150: the spacing 250 and half a width reach 300 past its
    // bounds shrunk by one, so the tracks 900, 1100 and 1300 are blocked.
    let obs = fixed(
        0,
        Owner::Obstruction(0),
        Class::Fixed,
        (1500, 1050, 2500, 1150),
    );
    with_shared(pair(), vec![obs], &[], |sh, _| {
        let strips = strips_of(sh, true);
        let w = Worker::build(sh, &strips[0], 0, vec![ir(0, 0, 0, (1000, 3000), 0)]);
        for t in [900, 1100, 1300] {
            assert!(w.get_cost(0, t).1 > 0, "{t}");
        }
        for t in [700, 1500] {
            assert_eq!(w.get_cost(0, t).1, 0, "{t}");
        }
    });
}

#[test]
fn a_pin_of_the_same_net_under_a_wire_is_no_overlap_and_one_of_another_net_is() {
    let pin = |id| fixed(0, Owner::Net(id), Class::Fixed, (1500, 1050, 2500, 1150));
    with_shared(pair(), vec![pin(0)], &[], |sh, _| {
        let strips = strips_of(sh, true);
        let w = Worker::build(
            sh,
            &strips[0],
            0,
            vec![ir(0, 0, 0, (1000, 3000), 0), ir(1, 1, 0, (1000, 3000), 0)],
        );
        assert_eq!(w.get_cost(0, 1100).1, 0);
        assert!(w.get_cost(1, 1100).1 > 0);
    });
}

#[test]
fn the_queue_is_the_length_plus_a_thousand_pitches_for_a_pin_longest_first_then_by_id() {
    with_shared(pair(), Vec::new(), &[], |sh, _| {
        let strips = strips_of(sh, true);
        let mut p = ir(0, 0, 0, (1000, 1100), 0);
        p.pin = Some(100);
        let irs = vec![
            ir(0, 0, 0, (1000, 1100), 0),
            ir(0, 0, 0, (1000, 3000), 0),
            p,
            ir(0, 0, 0, (1000, 1100), 0),
        ];
        let mut w = Worker::build(sh, &strips[0], 0, irs);
        w.sort_iroutes();
        let order: Vec<u32> = w.queue.iter().map(|k| k.1).collect();
        assert_eq!(order, [2, 1, 0, 3]);
    });
}

#[test]
fn clock_iroutes_are_assigned_before_the_others() {
    let two = vec![
        net(0, vec![(0, 0, 0, 1)], vec![], &[(300, 1100)]),
        net(1, vec![(0, 0, 0, 1)], vec![], &[(300, 1100)]),
    ];
    with_shared(two, Vec::new(), &[false, true], |sh, st| {
        let strips = strips_of(sh, true);
        let irs = make_iroutes(sh, st, &strips[0], 0);
        assert!(!irs[0].clock && irs[1].clock);
        let mut w = Worker::build(sh, &strips[0], 0, irs);
        // The hard mode queues the clock nets, the other mode the rest.
        w.hard = true;
        w.sort_iroutes();
        assert_eq!(w.queue.iter().map(|k| k.1).collect::<Vec<_>>(), [1]);
        w.queue.clear();
        w.irs[1].queued = None;
        w.hard = false;
        w.sort_iroutes();
        assert_eq!(w.queue.iter().map(|k| k.1).collect::<Vec<_>>(), [0]);
    });
}

#[test]
fn iteration_one_moves_an_overlapping_iroute_to_a_free_track() {
    with_shared(pair(), Vec::new(), &[], |sh, _| {
        let strips = strips_of(sh, true);
        let a = ir(0, 0, 0, (1000, 3000), 1100);
        let b = ir(1, 1, 0, (1000, 3000), 1100);
        let w = Worker::build(sh, &strips[0], 1, vec![a, b]);
        assert_eq!(w.tot_cost, 2 * 2001);
        let out = w.run();
        let t: Vec<i32> = out.placed.iter().map(|p| p.1).collect();
        // The first of equal cost leaves: from the middle track upwards the first track with
        // no overlap is 1500.
        assert_eq!(t, [1500, 1100]);
        assert_eq!(out.num_assigned, 1);
        assert_eq!(
            out.tot_cost, 0,
            "the cost after the move is the overlap that is left"
        );
    });
}

#[test]
fn a_cell_with_no_track_is_reported_and_the_iroute_stays_unplaced() {
    // A guide whose first cell has no track of the layer: the tracks of the input start at 100
    // with a pitch of 200; take the layer's tracks away from row 0.
    let nets = vec![net(0, vec![(0, 0, 0, 1)], vec![], &[])];
    let mut inp = input(4, nets);
    for l in &mut inp.layers {
        l.tracks.retain(|&t| t >= 2000);
    }
    let store = Store::build(tech(), Vec::new(), Scope::Routed).unwrap();
    let r = super::assign_tracks(
        &inp,
        &store,
        &options(),
        &[],
        &craft_kernel::Job::default(),
        &craft_api::live::Live::none(),
    )
    .unwrap();
    assert_eq!(r.report.no_track, 1);
    assert_eq!(r.wires.len(), 0);
    let note = &r.report.notes[0];
    assert_eq!(note.code(), crate::codes::NO_TRACK_IN_GCELL);
    assert!(
        note.message.contains("net 0") && note.message.contains("(0, 0)"),
        "{}",
        note.message
    );
}

#[test]
fn the_strips_split_each_direction_into_fifty_cells_over_the_layers_of_that_direction() {
    // 120 cells: strips of 50, 50 and 20 across the wires, one set per direction.
    let input = input(120, Vec::new());
    let store = Store::build(tech(), Vec::new(), Scope::Routed).unwrap();
    let pairs = choose_vias(&input, store.tech()).unwrap();
    let kit = kit_of(&input, pairs, store.tech(), &options(), &mut Vec::new()).unwrap();
    let sh = Shared::new(&kit, &input, &[], &store, &[]).unwrap();
    let rows = strips_of(&sh, true);
    let cols = strips_of(&sh, false);
    // `m1` and `m3` are horizontal, `m2` vertical: a strip holds the layers of one direction.
    assert!(rows.iter().all(|s| s.horizontal && s.layers == [0, 2]));
    assert!(cols.iter().all(|s| !s.horizontal && s.layers == [1]));
    let across = |s: &super::Strip| {
        if s.horizontal {
            (s.route.y0, s.route.y1)
        } else {
            (s.route.x0, s.route.x1)
        }
    };
    for strips in [&rows, &cols] {
        let spans: Vec<(i32, i32)> = strips.iter().map(across).collect();
        assert_eq!(
            spans,
            [(0, 100_000), (100_000, 200_000), (200_000, 240_000)]
        );
    }
}

#[test]
fn a_spacing_table_keeps_wires_and_fixed_shapes_further_across_the_tracks() {
    use craft_db::library::{
        RoutingSpacingTable, RoutingTableKind, SpanLengthRow, SpanLengthTable,
    };
    let mut rules = vec![LayerRules::default(); 5];
    // Across the tracks of `m1`: 350 between two wires, so two tracks (a gap of 300) are too few.
    rules[0].routing_spacing_tables = vec![RoutingSpacingTable {
        wrong_direction: false,
        same_mask: false,
        except_eol: None,
        kind: RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
            exact_span_lengths: Vec::new(),
            prl: vec![0],
            rows: vec![SpanLengthRow {
                span_length: 0,
                allowance: None,
                exact_self: None,
                eol: None,
                spacing: vec![350],
            }],
        }),
    }];
    let t = Tech::new(&lib_layers(), &rules, 1000, 1).0;
    with_shared_of(t, pair(), Vec::new(), &[], |sh, _| {
        let strips = strips_of(sh, true);
        let a = ir(0, 0, 0, (1000, 3000), 0);
        let b = ir(1, 1, 0, (1000, 3000), 0);
        let mut w = Worker::build(sh, &strips[0], 0, vec![a, b]);
        placed(&mut w, 0, 1100);
        assert!(w.get_cost(1, 700).1 > 0);
        assert_eq!(w.get_cost(1, 500), (0, 0));
        // A supply rail 100 wide keeps the wire of default width the same way.
        let rail = Bx {
            x0: 0,
            y0: 0,
            x1: 8000,
            y1: 100,
        };
        // The classic part is bloated as without tables; the table keeps a gap of 350 across
        // the tracks.
        let (bloat, table) = sh.bloat_of(0, Kind::Supply, rail, true);
        assert_eq!((bloat, table.map(|t| t.across())), (150, Some(350)));
        let pad = Bx {
            x0: -50,
            y0: -50,
            x1: 50,
            y1: 50,
        };
        let (bloat, table) = sh.obs_via_bloat(0, pad, rail);
        assert_eq!((bloat, table.map(|t| t.across())), (50, Some(350)));
    });
}

#[test]
fn a_spacing_along_the_wires_leaves_the_next_track_to_the_assignment() {
    use craft_db::library::{RoutingSpacingTable, RoutingTableKind};
    let mut rules = vec![LayerRules::default(); 5];
    // 350 along the tracks of `m1`, nothing across them.
    rules[0].routing_spacing_tables = vec![RoutingSpacingTable {
        wrong_direction: true,
        same_mask: false,
        except_eol: None,
        kind: RoutingTableKind::ParallelRunLength {
            lengths: vec![0],
            widths: vec![0],
            spacing: vec![350],
            except_within: vec![None],
        },
    }];
    let t = Tech::new(&lib_layers(), &rules, 1000, 1).0;
    with_shared_of(t, pair(), Vec::new(), &[], |sh, _| {
        let strips = strips_of(sh, true);
        let a = ir(0, 0, 0, (1000, 3000), 0);
        let b = ir(1, 1, 0, (1000, 3000), 0);
        let mut w = Worker::build(sh, &strips[0], 0, vec![a, b]);
        placed(&mut w, 0, 1100);
        // The track of the wire stays taken and the next one is free beside it.
        assert!(w.get_cost(1, 1100).1 > 0);
        assert_eq!(w.get_cost(1, 900), (0, 0));
        // Past its end, at x = 3050, the next track keeps the corner distance: 350 between
        // shapes 100 apart across, so a gap of 335 along is legal and 300 is not.
        let past = |from| {
            let a = ir(0, 0, 0, (1000, 3000), 0);
            let b = ir(1, 1, 0, (from, 5000), 0);
            let mut w = Worker::build(sh, &strips[0], 0, vec![a, b]);
            placed(&mut w, 0, 1100);
            w.get_cost(1, 900).1
        };
        assert!(past(3400) > 0, "a gap of 300");
        assert_eq!(past(3500), 0, "a gap of 400");
    });
}

#[test]
fn a_fixed_shape_is_blocked_by_each_table_in_its_own_direction() {
    use craft_db::library::{RoutingSpacingTable, RoutingTableKind};
    let mut rules = vec![LayerRules::default(); 5];
    // 150 across the tracks of `m1`, 1200 along them.
    let table = |wrong_direction, spacing| RoutingSpacingTable {
        wrong_direction,
        same_mask: false,
        except_eol: None,
        kind: RoutingTableKind::ParallelRunLength {
            lengths: vec![0],
            widths: vec![0],
            spacing: vec![spacing],
            except_within: vec![None],
        },
    };
    rules[0].routing_spacing_tables = vec![table(false, 150), table(true, 1200)];
    let t = Tech::new(&lib_layers(), &rules, 1000, 1).0;
    // A supply rail from x = 4000 to 6000 and y = 1000 to 1100.
    let rail = fixed(
        0,
        Owner::FloatingPower,
        Class::Special,
        (4000, 1000, 6000, 1100),
    );
    with_shared_of(t, pair(), vec![rail], &[], |sh, _| {
        let strips = strips_of(sh, true);
        let cost = |span: (i32, i32), track| {
            let a = ir(0, 0, 0, span, 0);
            let w = Worker::build(sh, &strips[0], 0, vec![a]);
            w.get_cost(0, track).1
        };
        // Beside the rail: the gap to the wire on track 900 is 50, on track 700 it is 250.
        assert!(cost((4500, 5500), 900) > 0, "50 below");
        assert_eq!(cost((4500, 5500), 700), 0, "250 below");
        // Two tracks below, a gap of 250 across: only the corner distance of 1200 is kept,
        // so 1150 along is too close and 1200 is not.
        assert!(cost((1000, 2800), 700) > 0, "1150 along, 250 across");
        assert_eq!(cost((1000, 2700), 700), 0, "1250 along, 250 across");
        // On its track, short of it: 1200 is kept along.
        assert!(cost((1000, 2800), 1100) > 0, "1150 ahead");
        assert_eq!(cost((1000, 2700), 1100), 0, "1250 ahead");
    });
}

#[test]
fn an_exact_gap_of_a_table_opens_that_track_and_not_the_one_beyond() {
    use craft_db::library::{
        RoutingSpacingTable, RoutingTableKind, SpanAllowance, SpanLengthRow, SpanLengthTable,
    };
    let mut rules = vec![LayerRules::default(); 5];
    // 600 across the tracks of `m1`, or exactly 100: the next track, not the second.
    rules[0].routing_spacing_tables = vec![RoutingSpacingTable {
        wrong_direction: false,
        same_mask: false,
        except_eol: None,
        kind: RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
            exact_span_lengths: Vec::new(),
            prl: vec![0],
            rows: vec![SpanLengthRow {
                span_length: 0,
                allowance: Some(SpanAllowance::Exact(100)),
                exact_self: None,
                eol: None,
                spacing: vec![600],
            }],
        }),
    }];
    let t = Tech::new(&lib_layers(), &rules, 1000, 1).0;
    with_shared_of(t, pair(), Vec::new(), &[], |sh, _| {
        let strips = strips_of(sh, true);
        let a = ir(0, 0, 0, (1000, 3000), 0);
        let b = ir(1, 1, 0, (1000, 3000), 0);
        let mut w = Worker::build(sh, &strips[0], 0, vec![a, b]);
        placed(&mut w, 0, 1100);
        assert_eq!(w.get_cost(1, 900), (0, 0));
        assert!(w.get_cost(1, 700).1 > 0);
    });
}

#[test]
fn an_exact_gap_of_a_table_opens_that_track_past_the_end_of_a_wire() {
    use craft_db::library::{
        RoutingSpacingTable, RoutingTableKind, SpanAllowance, SpanLengthRow, SpanLengthTable,
    };
    // 600 across the tracks of `m1` from a run length of -500, or exactly `exact`.
    let costs = |exact| {
        let mut rules = vec![LayerRules::default(); 5];
        rules[0].routing_spacing_tables = vec![RoutingSpacingTable {
            wrong_direction: false,
            same_mask: false,
            except_eol: None,
            kind: RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
                exact_span_lengths: Vec::new(),
                prl: vec![-500],
                rows: vec![SpanLengthRow {
                    span_length: 0,
                    allowance: Some(SpanAllowance::Exact(exact)),
                    exact_self: None,
                    eol: None,
                    spacing: vec![600],
                }],
            }),
        }];
        let t = Tech::new(&lib_layers(), &rules, 1000, 1).0;
        let mut out = [0; 3];
        with_shared_of(t, pair(), Vec::new(), &[], |sh, _| {
            let strips = strips_of(sh, true);
            // The metal of `a` ends at 3050 and that of `b` starts `gap` further.
            let cost = |gap: i32, track| {
                let a = ir(0, 0, 0, (1000, 3000), 0);
                let b = ir(1, 1, 0, (3100 + gap, 5000), 0);
                let mut w = Worker::build(sh, &strips[0], 0, vec![a, b]);
                placed(&mut w, 0, 1100);
                w.get_cost(1, track).1
            };
            out = [cost(300, 900), cost(300, 700), cost(600, 700)];
        });
        out
    };
    let [next, second, far] = costs(100);
    assert_eq!(next, 0, "the exact gap on the next track");
    assert!(second > 0, "a gap of 300");
    assert_eq!(far, 0, "beyond the run length");
    assert!(costs(101)[0] > 0, "a gap of 100 with 101 allowed");
}

#[test]
fn an_exact_gap_beside_a_fixed_shape_is_read_to_the_unit() {
    use craft_db::library::{
        RoutingSpacingTable, RoutingTableKind, SpanAllowance, SpanLengthRow, SpanLengthTable,
    };
    // A supply rail from y = 1050: the gap to the wire on track 900 is 100, on track 700 it
    // is 300.
    let rail = fixed(
        0,
        Owner::FloatingPower,
        Class::Special,
        (1000, 1050, 7000, 1150),
    );
    // The cost of the two tracks under a table of 600, or exactly `exact`.
    let costs = |exact| {
        let mut rules = vec![LayerRules::default(); 5];
        rules[0].routing_spacing_tables = vec![RoutingSpacingTable {
            wrong_direction: false,
            same_mask: false,
            except_eol: None,
            kind: RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
                exact_span_lengths: Vec::new(),
                prl: vec![0],
                rows: vec![SpanLengthRow {
                    span_length: 0,
                    allowance: Some(SpanAllowance::Exact(exact)),
                    exact_self: None,
                    eol: None,
                    spacing: vec![600],
                }],
            }),
        }];
        let t = Tech::new(&lib_layers(), &rules, 1000, 1).0;
        let mut out = [0, 0];
        with_shared_of(t, pair(), vec![rail], &[], |sh, _| {
            let strips = strips_of(sh, true);
            let a = ir(0, 0, 0, (3000, 5000), 0);
            let w = Worker::build(sh, &strips[0], 0, vec![a]);
            out = [w.get_cost(0, 900).1, w.get_cost(0, 700).1];
        });
        out
    };
    let [near, far] = costs(100);
    assert_eq!(near, 0, "the exact gap");
    assert!(far > 0, "a gap of 300");
    for exact in [99, 101] {
        assert!(costs(exact)[0] > 0, "a gap of 100 with {exact} allowed");
    }
}
