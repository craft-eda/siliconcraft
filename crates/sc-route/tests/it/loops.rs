//! A net that leaves the detailed router or the ECO holds no wire or via that only closes a
//! loop: the check of the repair on hand-made metal, and the nets of routed fixtures.

use sc_core::geom::Point;
use sc_route::detailed::{
    DetailedInput, DetailedResult, RoutedNet, RoutedVia, RoutedWire, Terminal, independent_cycles,
    without_loops,
};

use crate::detailed::{input, net, options, tech, term};

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn w(layer: u8, a: (i32, i32), b: (i32, i32)) -> RoutedWire {
    RoutedWire {
        layer,
        a: p(a.0, a.1),
        b: p(b.0, b.1),
    }
}

fn sorted(mut r: RoutedNet) -> RoutedNet {
    r.wires.sort_unstable();
    r.vias.sort_unstable();
    r
}

/// The input with one net of the terminals `t`, and the cycles of `r` and the metal without
/// them.
fn run(t: Vec<Terminal>, r: &RoutedNet) -> (u32, RoutedNet, u32) {
    let i = input(4, vec![net(0, t)]);
    let tech = tech(|_| {});
    let o = options();
    let before = independent_cycles(&i, &tech, &o, 0, r).unwrap();
    let out = without_loops(&i, &tech, &o, 0, r).unwrap();
    let after = independent_cycles(&i, &tech, &o, 0, &out).unwrap();
    (before, out, after)
}

/// The cycles of every net of a routed result, which the fixtures that route assert are none.
pub(crate) fn assert_loop_free(i: &DetailedInput, t: &sc_drc::Tech, r: &DetailedResult) {
    for (k, route) in r.routes.iter().enumerate() {
        let c = independent_cycles(i, t, &options(), k, route).unwrap();
        assert_eq!(c, 0, "net {k} holds a loop");
    }
}

#[test]
fn a_rectangle_of_wires_on_one_layer_loses_the_three_wires_that_close_it() {
    let direct = w(0, (500, 500), (1500, 500));
    let r = sorted(RoutedNet {
        wires: vec![
            direct,
            w(0, (500, 500), (500, 900)),
            w(0, (500, 900), (1500, 900)),
            w(0, (1500, 500), (1500, 900)),
        ],
        vias: vec![],
    });
    let (before, out, after) = run(vec![term(500, 500, 0), term(1500, 500, 0)], &r);
    assert_eq!((before, after), (1, 0));
    assert_eq!(out.wires, vec![direct]);
}

#[test]
fn a_loop_through_two_vias_and_a_wire_of_the_layer_above_goes() {
    let direct = w(0, (500, 500), (1500, 500));
    let v = |x| RoutedVia {
        via: 0,
        at: p(x, 500),
    };
    let r = sorted(RoutedNet {
        wires: vec![direct, w(1, (500, 500), (1500, 500))],
        vias: vec![v(500), v(1500)],
    });
    let (before, out, after) = run(vec![term(500, 500, 0), term(1500, 500, 0)], &r);
    assert_eq!((before, after), (1, 0));
    assert_eq!(out.wires, vec![direct]);
    assert_eq!(out.vias, Vec::<RoutedVia>::new());
}

#[test]
fn two_loops_of_one_net_both_go() {
    let a = w(0, (500, 500), (1500, 500));
    let b = w(0, (1500, 500), (2500, 500));
    let r = sorted(RoutedNet {
        wires: vec![
            a,
            b,
            w(0, (500, 500), (500, 900)),
            w(0, (500, 900), (1500, 900)),
            w(0, (1500, 500), (1500, 900)),
            w(0, (1500, 900), (2500, 900)),
            w(0, (2500, 500), (2500, 900)),
        ],
        vias: vec![],
    });
    let t = vec![term(500, 500, 0), term(1500, 500, 0), term(2500, 500, 0)];
    let (before, out, after) = run(t, &r);
    assert_eq!((before, after), (2, 0));
    assert_eq!(
        out.wires,
        sorted(RoutedNet {
            wires: vec![a, b],
            vias: vec![]
        })
        .wires
    );
}

#[test]
fn a_pin_the_current_flows_through_keeps_both_wires_and_its_via() {
    // The second pin is on the layer above, reached by its access via from the wire that runs
    // through it; the long way round from the first pin to the third is the loop.
    let via = RoutedVia {
        via: 0,
        at: p(1500, 500),
    };
    let ab = w(0, (500, 500), (1500, 500));
    let bc = w(0, (1500, 500), (2500, 500));
    let r = sorted(RoutedNet {
        wires: vec![
            ab,
            bc,
            w(0, (500, 500), (500, 900)),
            w(0, (500, 900), (2500, 900)),
            w(0, (2500, 500), (2500, 900)),
        ],
        vias: vec![via],
    });
    let mid = Terminal {
        at: p(1500, 500),
        layer: 1,
        via: Some(0),
    };
    let (before, out, after) = run(vec![term(500, 500, 0), mid, term(2500, 500, 0)], &r);
    assert_eq!((before, after), (1, 0));
    assert_eq!(
        out.wires,
        sorted(RoutedNet {
            wires: vec![ab, bc],
            vias: vec![]
        })
        .wires
    );
    assert_eq!(out.vias, vec![via]);
}

#[test]
fn a_net_without_a_loop_stays_wire_for_wire() {
    // A tree with a branch that ends in no pin: no loop, so nothing goes.
    let r = sorted(RoutedNet {
        wires: vec![
            w(0, (500, 500), (1500, 500)),
            w(0, (1500, 500), (2500, 500)),
            w(0, (1500, 500), (1500, 900)),
        ],
        vias: vec![],
    });
    let (before, out, after) = run(vec![term(500, 500, 0), term(2500, 500, 0)], &r);
    assert_eq!((before, after), (0, 0));
    assert_eq!(out, r);
}

#[test]
fn a_branch_that_ends_in_no_pin_stays_when_the_loop_beside_it_goes() {
    let direct = w(0, (500, 500), (1500, 500));
    let stub = w(0, (1500, 100), (1500, 500));
    let r = sorted(RoutedNet {
        wires: vec![
            direct,
            stub,
            w(0, (500, 500), (500, 900)),
            w(0, (500, 900), (1500, 900)),
            w(0, (1500, 500), (1500, 900)),
        ],
        vias: vec![],
    });
    let (before, out, after) = run(vec![term(500, 500, 0), term(1500, 500, 0)], &r);
    assert_eq!((before, after), (1, 0));
    assert_eq!(
        out.wires,
        sorted(RoutedNet {
            wires: vec![direct, stub],
            vias: vec![]
        })
        .wires
    );
}

#[test]
fn a_branch_on_the_loop_goes_with_it() {
    let direct = w(0, (500, 500), (1500, 500));
    let r = sorted(RoutedNet {
        wires: vec![
            direct,
            w(0, (1500, 500), (1500, 900)),
            w(0, (500, 500), (500, 900)),
            w(0, (500, 900), (1500, 900)),
        ],
        vias: vec![],
    });
    let (before, out, after) = run(vec![term(500, 500, 0), term(1500, 500, 0)], &r);
    assert_eq!((before, after), (1, 0));
    assert_eq!(out.wires, vec![direct]);
}

#[test]
fn overlapping_wires_on_one_line_are_one_wire_and_no_loop() {
    let r = sorted(RoutedNet {
        wires: vec![w(0, (500, 500), (1500, 500)), w(0, (900, 500), (2500, 500))],
        vias: vec![],
    });
    let (before, out, _) = run(vec![term(500, 500, 0), term(2500, 500, 0)], &r);
    assert_eq!(before, 0);
    assert_eq!(out, r);
}

/// Net 0 on `m2` at x = 1100 from y = 500 to y = 3900, with a hop to `m3` between y = 1500 and
/// y = 2500 that runs beside the `m2` wire between its two vias: a loop.
fn hop_loop() -> (Vec<Terminal>, RoutedNet) {
    let hop = RoutedNet {
        wires: vec![w(2, (1100, 1500), (1100, 2500))],
        vias: vec![
            RoutedVia {
                via: 1,
                at: p(1100, 1500),
            },
            RoutedVia {
                via: 1,
                at: p(1100, 2500),
            },
        ],
    };
    let mut r = hop;
    r.wires.push(w(1, (1100, 500), (1100, 3900)));
    (vec![term(1100, 500, 1), term(1100, 3900, 1)], sorted(r))
}

fn hop_input(t: Vec<Terminal>, held: Option<RoutedNet>) -> DetailedInput {
    let mut i = input(4, vec![net(0, t)]);
    if let Some(h) = held {
        i.held = sc_route::detailed::held::Held::new(vec![sc_route::detailed::held::HeldNet {
            net: 0,
            route: h,
            shapes: Vec::new(),
        }]);
    }
    i
}

#[test]
fn a_loop_that_a_held_hop_closes_loses_the_piece_that_bypasses_the_hop() {
    let (t, r) = hop_loop();
    let tech = tech(|_| {});
    let o = options();
    let i = hop_input(t.clone(), None);
    assert_eq!(independent_cycles(&i, &tech, &o, 0, &r).unwrap(), 1);
    let free = without_loops(&i, &tech, &o, 0, &r).unwrap();
    assert_eq!(independent_cycles(&i, &tech, &o, 0, &free).unwrap(), 0);
    // Without the hold the loop goes by taking out the hop (or the wire it runs beside).
    assert_ne!(free, r);
    let hop = RoutedNet {
        wires: vec![w(2, (1100, 1500), (1100, 2500))],
        vias: vec![
            RoutedVia {
                via: 1,
                at: p(1100, 1500),
            },
            RoutedVia {
                via: 1,
                at: p(1100, 2500),
            },
        ],
    };
    // With the hop held the whole hop stays, whatever else the cut takes.
    let held = hop_input(t, Some(hop.clone()));
    let kept = without_loops(&held, &tech, &o, 0, &r).unwrap();
    assert!(hop.wires.iter().all(|x| kept.wires.contains(x)), "{kept:?}");
    assert!(hop.vias.iter().all(|x| kept.vias.contains(x)), "{kept:?}");
    // The piece of the wire that bypasses the hop goes and the hop and the wire at its ends stay.
    assert_eq!(independent_cycles(&held, &tech, &o, 0, &kept).unwrap(), 0);
    assert!(
        !kept.wires.contains(&w(1, (1100, 1500), (1100, 2500))),
        "{kept:?}"
    );
    assert!(
        kept.wires.contains(&w(1, (1100, 500), (1100, 1500))),
        "{kept:?}"
    );
    assert!(
        kept.wires.contains(&w(1, (1100, 2500), (1100, 3900))),
        "{kept:?}"
    );
}

#[test]
fn a_cut_that_would_leave_a_held_hop_with_no_way_to_the_pins_is_not_made() {
    // The straight wire joins the pins; a detour of `m1` and `m2` with a hop to `m3` in it
    // closes a loop. Every piece of the detour but the hop is cut by the loop removal, which
    // would leave the hop alone.
    let via = |via, x, y| RoutedVia { via, at: p(x, y) };
    let mut r = RoutedNet {
        wires: vec![
            w(1, (1100, 500), (1100, 3900)),
            w(0, (1100, 1500), (1500, 1500)),
            w(1, (1500, 1500), (1500, 1700)),
            w(2, (1500, 1700), (1500, 2300)),
            w(1, (1500, 2300), (1500, 2500)),
            w(0, (1100, 2500), (1500, 2500)),
        ],
        vias: vec![
            via(0, 1100, 1500),
            via(0, 1500, 1500),
            via(1, 1500, 1700),
            via(1, 1500, 2300),
            via(0, 1500, 2500),
            via(0, 1100, 2500),
        ],
    };
    r = sorted(r);
    let t = vec![term(1100, 500, 1), term(1100, 3900, 1)];
    let tech = tech(|_| {});
    let o = options();
    let free = hop_input(t.clone(), None);
    assert_eq!(independent_cycles(&free, &tech, &o, 0, &r).unwrap(), 1);
    let cut = without_loops(&free, &tech, &o, 0, &r).unwrap();
    assert_eq!(independent_cycles(&free, &tech, &o, 0, &cut).unwrap(), 0);
    assert!(
        !cut.wires.contains(&w(2, (1500, 1700), (1500, 2300))),
        "{cut:?}"
    );
    let hop = RoutedNet {
        wires: vec![w(2, (1500, 1700), (1500, 2300))],
        vias: vec![via(1, 1500, 1700), via(1, 1500, 2300)],
    };
    let held = hop_input(t, Some(hop));
    let kept = without_loops(&held, &tech, &o, 0, &r).unwrap();
    // The straight piece is the shorter way, so the detour with the hop is what the search
    // would cut, which leaves the hop with no way to the pins: the loop stays, with the hop in it.
    assert_eq!(kept, r);
    assert_eq!(independent_cycles(&held, &tech, &o, 0, &kept).unwrap(), 1);
}

#[test]
fn a_pin_on_a_wire_it_has_no_end_at_joins_the_wire_and_the_loop_beside_it_goes() {
    // The pin in the middle of the straight wire has no node of its own; the rectangle of wires
    // is the loop.
    let direct = w(0, (500, 500), (1500, 500));
    let r = sorted(RoutedNet {
        wires: vec![
            direct,
            w(0, (500, 500), (500, 900)),
            w(0, (500, 900), (1500, 900)),
            w(0, (1500, 500), (1500, 900)),
        ],
        vias: vec![],
    });
    let t = vec![term(500, 500, 0), term(1000, 500, 0), term(1500, 500, 0)];
    let (before, out, after) = run(t, &r);
    assert_eq!((before, after), (1, 0));
    assert_eq!(
        out.wires,
        vec![
            w(0, (500, 500), (1000, 500)),
            w(0, (1000, 500), (1500, 500))
        ]
    );
}
