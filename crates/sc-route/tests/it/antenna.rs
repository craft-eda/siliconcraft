//! Antenna repair with jumpers on hand-made nets: exact hop positions, layers and reasons.
//!
//! Layers: `m1` (0, horizontal), `v1` (1), `m2` (2, vertical), `v2` (3), `m3` (4, horizontal),
//! all 100 wide, 1000 DBU per micron, spacing 100, manufacturing grid 10. The gate has the
//! area 0.1 square microns. The vias are 100 by 100 pads with a 50 cut, so a hop is 200 long:
//! two pads of half extent 50 and the spacing 100 between them.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "small hand-made numbers"
)]

use craft_core::geom::{Point, Rect};
use craft_db::library::{
    AntennaRatio, AntennaRules, CutClass, CutClassRef, CutSameKind, CutSpacing, CutSpacingTable,
    CutTableEntry, Direction, Layer, LayerArea, LayerKind, LayerRules, PinAntenna, PinAntennaModel,
    RangeThen, Spacing, SpacingRule,
};
use craft_kernel::Job;
use sc_drc::antenna::AntennaTech;
use sc_drc::antenna::net::PinRef;
use sc_drc::shape::rect;
use sc_drc::{Class, Owner, Scope, Shape, Store, Tech};
use sc_route::antenna::model::{NetBuf, ViaEl, Wire, path_rect};
use sc_route::antenna::{
    Conflicts, HeldHops, HopVia, LayerGeom, NewVia, NewWire, Options, Outcome, Reason, RepairTech,
    Source, join_held, repair, repair_with,
};

const M1: u16 = 0;
const M2: u16 = 2;
const M3: u16 = 4;

fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn layers() -> Vec<Layer> {
    let l = |name: &str, kind, direction| Layer {
        masks: None,
        name: name.to_owned(),
        kind,
        direction,
        pitch: pt(200, 200),
        offset: pt(0, 0),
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

fn antenna_rules(f: impl Fn(usize, &mut AntennaRules)) -> Vec<LayerRules> {
    let mut rules = vec![LayerRules::default(); 5];
    for l in [0, 2, 4] {
        rules[l].spacing.push(Spacing {
            min: 100,
            rule: SpacingRule::Plain,
        });
        let mut a = AntennaRules {
            oxide: 1,
            ..AntennaRules::default()
        };
        f(l, &mut a);
        rules[l].antenna.push(a);
    }
    rules
}

/// The partial area ratio 4 on `m2` and `m3` only.
fn partial_m2_m3(l: usize, a: &mut AntennaRules) {
    if l >= 2 {
        a.area_ratio = Some(4.0);
    }
}

struct Tt {
    antenna: AntennaTech,
    drc: Tech,
    hops: Vec<Option<HopVia>>,
}

fn tt(f: impl Fn(usize, &mut AntennaRules)) -> Tt {
    tt_with(f, |_| {})
}

/// [`tt`] with `g` editing the rules of the layers (the design rules, such as a minimum area).
fn tt_with(f: impl Fn(usize, &mut AntennaRules), g: impl Fn(&mut [LayerRules])) -> Tt {
    let mut rules = antenna_rules(f);
    g(&mut rules);
    let (antenna, _) = AntennaTech::new(&layers(), &rules, 1000);
    let (drc, _) = Tech::new(&layers(), &rules, 1000, 10);
    let via = |lib, bottom, cut, top| HopVia {
        lib,
        bottom,
        top,
        shapes: vec![
            (bottom, rect(-50, -50, 50, 50)),
            (cut, rect(-25, -25, 25, 25)),
            (top, rect(-50, -50, 50, 50)),
        ],
    };
    Tt {
        antenna,
        drc,
        hops: vec![
            Some(via(6, 0, 1, 2)),
            None,
            Some(via(7, 2, 3, 4)),
            None,
            None,
        ],
    }
}

impl Tt {
    fn tech(&self) -> RepairTech<'_> {
        let g = |h| {
            Some(LayerGeom {
                horizontal: h,
                width: 100,
            })
        };
        RepairTech {
            antenna: &self.antenna,
            drc: &self.drc,
            layers: vec![g(true), None, g(false), None, g(true)],
            hops: self.hops.clone(),
        }
    }
}

fn gate(area: f64, diff: f64) -> PinAntenna {
    let mut a = PinAntenna::default();
    let mut m = PinAntennaModel::new(1);
    if area > 0.0 {
        m.gate_area.push(LayerArea {
            layer: None,
            area_um2: area,
        });
    }
    a.models.push(m);
    if diff > 0.0 {
        a.diff_area.push(LayerArea {
            layer: None,
            area_um2: diff,
        });
    }
    a
}

struct HandPin {
    inst: u32,
    pin: u16,
    input: bool,
    antenna: PinAntenna,
    shape: (u16, Rect),
}

struct HandNet {
    id: u32,
    wires: Vec<Wire>,
    vias: Vec<Vec<(u16, Rect)>>,
    pins: Vec<HandPin>,
}

struct Hand(Vec<HandNet>);

impl Source for Hand {
    fn count(&self) -> usize {
        self.0.iter().map(|n| n.id as usize + 1).max().unwrap_or(0)
    }

    fn cost(&self, n: usize) -> u32 {
        self.0
            .iter()
            .find(|x| x.id as usize == n)
            .map_or(0, |x| 10 + x.wires.len() as u32)
    }

    fn load<'a>(&'a self, n: usize, buf: &mut NetBuf<'a>) {
        let Some(net) = self.0.iter().find(|x| x.id as usize == n) else {
            return;
        };
        buf.wires.clone_from(&net.wires);
        for (i, v) in net.vias.iter().enumerate() {
            buf.vias.push(ViaEl {
                row: i as u32,
                shapes: v.clone(),
            });
        }
        for (k, p) in net.pins.iter().enumerate() {
            buf.pin_shapes.push(p.shape);
            buf.pins.push(PinRef {
                inst: p.inst,
                pin: p.pin,
                antenna: &p.antenna,
                input: p.input,
                shapes: (k as u32, k as u32 + 1),
            });
        }
    }
}

fn wire(row: u32, layer: u16, a: Point, b: Point) -> Wire {
    let r = path_rect(a, b, 100, (50, 50)).unwrap();
    Wire::of_seg(row, layer, (a, b), 100, (50, 50), true, r)
}

fn via_at(at: Point) -> Vec<(u16, Rect)> {
    let p = |l, x0, y0, x1, y1| (l, rect(at.x + x0, at.y + y0, at.x + x1, at.y + y1));
    vec![
        p(0, -50, -50, 50, 50),
        p(1, -25, -25, 25, 25),
        p(2, -50, -50, 50, 50),
    ]
}

fn via2_at(at: Point) -> Vec<(u16, Rect)> {
    let p = |l, x0, y0, x1, y1| (l, rect(at.x + x0, at.y + y0, at.x + x1, at.y + y1));
    vec![
        p(2, -50, -50, 50, 50),
        p(3, -25, -25, 25, 25),
        p(4, -50, -50, 50, 50),
    ]
}

fn in_pin(inst: u32, x0: i32, d: f64) -> HandPin {
    HandPin {
        inst,
        pin: 0,
        input: true,
        antenna: gate(0.1, d),
        shape: (M1, rect(x0, 0, x0 + 100, 100)),
    }
}

/// A gate on `m1` at the origin, a via up to `m2` at (50, 50) and an `m2` wire of `len` from it.
fn column(id: u32, len: i32) -> HandNet {
    HandNet {
        id,
        wires: vec![wire(0, M2, pt(50, 50), pt(50, 50 + len))],
        vias: vec![via_at(pt(50, 50))],
        pins: vec![in_pin(7, 0, 0.0)],
    }
}

/// The column of net `k` (from 0) shifted by `200 * k`.
fn shifted(k: i32, step: i32, len: i32) -> HandNet {
    let dx = step * k;
    let mut n = column(k as u32 + 1, len);
    for w in &mut n.wires {
        w.a.x += dx;
        w.b.x += dx;
        w.rect = path_rect(w.a, w.b, 100, (50, 50)).unwrap();
    }
    n.vias = vec![via_at(pt(50 + dx, 50))];
    n.pins = vec![in_pin(100 + k as u32, dx, 0.0)];
    n
}

/// The store of the nets and the extra shapes.
fn store(t: &Tt, nets: &[HandNet], extra: &[Shape]) -> Store {
    let mut shapes: Vec<Shape> = extra.to_vec();
    for n in nets {
        let owner = Owner::Net(n.id);
        for w in &n.wires {
            shapes.push(Shape {
                layer: w.layer,
                owner,
                rect: w.rect,
                class: Class::Routed,
                mask: None,
            });
        }
        for v in &n.vias {
            for &(l, r) in v {
                shapes.push(Shape {
                    layer: l,
                    owner,
                    rect: r,
                    class: Class::Routed,
                    mask: None,
                });
            }
        }
        for p in &n.pins {
            shapes.push(Shape {
                layer: p.shape.0,
                owner,
                rect: p.shape.1,
                class: Class::Fixed,
                mask: None,
            });
        }
    }
    Store::build(t.drc.clone(), shapes, Scope::Routed).unwrap()
}

fn run(t: &Tt, nets: Vec<HandNet>, extra: &[Shape]) -> Outcome {
    let ids: Vec<u32> = nets.iter().map(|n| n.id).collect();
    let mut st = store(t, &nets, extra);
    repair(&Hand(nets), &t.tech(), &mut st, &ids, &Job::default()).unwrap()
}

fn run_with_opts(t: &Tt, nets: Vec<HandNet>, extra: &[Shape], opts: &Options<'_>) -> Outcome {
    let ids: Vec<u32> = nets.iter().map(|n| n.id).collect();
    let mut st = store(t, &nets, extra);
    repair_with(&Hand(nets), &t.tech(), &mut st, &ids, &Job::default(), opts).unwrap()
}

const WIRING: Options<'static> = Options {
    conflicts: Conflicts::Wiring,
    avoid: &[],
    carried: &[],
};

/// A wall of `class` and `owner` on `m3` along the whole wire of `column`.
fn wall(owner: Owner, class: Class) -> Shape {
    Shape {
        layer: M3,
        owner,
        rect: rect(0, 0, 100, 10_100),
        class,
        mask: None,
    }
}

#[test]
fn a_single_gate_gets_one_hop_as_far_from_it_as_its_limit_allows() {
    let t = tt(partial_m2_m3);
    let out = run(&t, vec![column(5, 10_000)], &[]);
    let r = &out.nets[0];
    assert_eq!(r.before.len(), 1);
    assert_eq!(
        (r.before[0].layer, r.before[0].inst, r.before[0].pin),
        (M2, 7, 0)
    );
    assert!(r.left.is_empty(), "{:?}", r.left);
    assert_eq!(r.after, []);
    // The piece of the gate holds the wire from y 0 to 3870 + 50: 100 * 3920 = 0.392, the
    // limit 0.4 less the margin of 2 percent.
    assert_eq!(r.hops.len(), 1);
    assert_eq!((r.hops[0].layer, r.hops[0].top), (M2, M3));
    assert_eq!(r.hops[0].at, [pt(50, 3870), pt(50, 4070)]);
    assert_eq!(r.removed, [0]);
    let w: Vec<(u16, Point, Point)> = r.wires.iter().map(|w| (w.layer, w.a, w.b)).collect();
    assert_eq!(
        w,
        [
            (M2, pt(50, 50), pt(50, 3870)),
            (M2, pt(50, 4070), pt(50, 10_050)),
            (M3, pt(50, 3870), pt(50, 4070)),
        ]
    );
    assert_eq!(r.vias.len(), 2);
    assert_eq!(
        (r.vias[0].lib, r.vias[0].at, r.vias[1].at),
        (7, pt(50, 3870), pt(50, 4070))
    );
}

#[test]
fn a_net_below_its_limit_is_not_touched() {
    let t = tt(partial_m2_m3);
    let out = run(&t, vec![column(5, 3_000)], &[]);
    let r = &out.nets[0];
    assert!(r.before.is_empty() && r.hops.is_empty() && r.wires.is_empty() && r.removed.is_empty());
}

#[test]
fn gates_in_one_piece_share_it_and_one_hop_relieves_them_all() {
    let t = tt(partial_m2_m3);
    let mut n = column(5, 10_000);
    // A second gate on the same pad: the piece has the gate area 0.2, so the limit is 0.8.
    n.pins.push(in_pin(8, 100, 0.0));
    let out = run(&t, vec![n], &[]);
    let r = &out.nets[0];
    assert_eq!(r.before.len(), 2);
    assert!(r.after.is_empty() && r.left.is_empty());
    assert_eq!(r.hops.len(), 1);
    // 100 * (7790 + 50) = 0.784 = 0.98 * 0.8.
    assert_eq!(r.hops[0].at, [pt(50, 7790), pt(50, 7990)]);
}

#[test]
fn two_gates_far_apart_get_a_hop_each() {
    let t = tt(partial_m2_m3);
    let mut n = column(5, 10_000);
    n.vias.push(via_at(pt(50, 10_050)));
    n.pins.push(HandPin {
        inst: 8,
        pin: 0,
        input: true,
        antenna: gate(0.1, 0.0),
        shape: (M1, rect(0, 10_000, 100, 10_100)),
    });
    let out = run(&t, vec![n], &[]);
    let r = &out.nets[0];
    assert!(
        r.after.is_empty() && r.left.is_empty(),
        "{:?} {:?}",
        r.after,
        r.left
    );
    let at: Vec<[Point; 2]> = r.hops.iter().map(|h| h.at).collect();
    assert_eq!(
        at,
        [[pt(50, 3870), pt(50, 4070)], [pt(50, 6030), pt(50, 6230)]]
    );
}

#[test]
fn the_diffusion_of_the_driver_in_the_piece_is_counted_with_and_without_the_cut() {
    // The driver at the far end has the diffusion area 0.5: the limit of the piece is 22.
    let diff = |l: usize, a: &mut AntennaRules| {
        partial_m2_m3(l, a);
        if l >= 2 {
            a.diff_area_ratio = Some(AntennaRatio::Pwl(vec![(0.0, 4.0), (1.0, 40.0)]));
        }
    };
    let t = tt(diff);
    let driver = |len: i32| {
        let mut n = column(5, len);
        n.vias.push(via_at(pt(50, 50 + len)));
        n.pins.push(HandPin {
            inst: 9,
            pin: 1,
            input: false,
            antenna: gate(0.0, 0.5),
            shape: (M1, rect(0, len, 100, len + 100)),
        });
        n
    };
    // 10.1 against 22: no violation.
    let out = run(&t, vec![driver(10_000)], &[]);
    assert!(out.nets[0].before.is_empty() && out.nets[0].hops.is_empty());
    // 30.1 against 22: the cut takes the driver away from the gate, whose limit is then 4.
    let out = run(&t, vec![driver(30_000)], &[]);
    let r = &out.nets[0];
    assert_eq!(r.before.len(), 1);
    assert_eq!(r.hops.len(), 1);
    assert_eq!(r.hops[0].at, [pt(50, 3870), pt(50, 4070)]);
    assert!(r.after.is_empty() && r.left.is_empty());
}

#[test]
fn a_blocked_best_position_takes_the_next_one_towards_the_gate() {
    let t = tt(partial_m2_m3);
    // Metal of another net on `m3` where the best hop would run (y 3820 to 4120).
    let block = Shape {
        layer: M3,
        owner: Owner::Net(99),
        rect: rect(0, 3_800, 100, 4_300),
        class: Class::Routed,
        mask: None,
    };
    let out = run(&t, vec![column(5, 10_000)], &[block]);
    let r = &out.nets[0];
    assert!(r.after.is_empty() && r.left.is_empty());
    // 3670 to 3870 meets the block and 3470 to 3670 is 80 from it (spacing 100); 3270 to 3470
    // is 280 away.
    assert_eq!(r.hops[0].at, [pt(50, 3270), pt(50, 3470)]);
}

#[test]
fn a_gate_that_no_position_can_serve_is_left_with_no_legal_place() {
    let t = tt(partial_m2_m3);
    // A wall of another net on `m3` along the whole wire.
    let wall = Shape {
        layer: M3,
        owner: Owner::Net(99),
        rect: rect(0, 0, 100, 10_100),
        class: Class::Routed,
        mask: None,
    };
    let out = run(&t, vec![column(5, 10_000)], &[wall]);
    let r = &out.nets[0];
    assert!(r.hops.is_empty() && r.wires.is_empty() && r.removed.is_empty());
    assert_eq!(r.left.len(), 1);
    assert_eq!(
        (
            r.left[0].reason,
            r.left[0].layer,
            r.left[0].inst,
            r.left[0].pin
        ),
        (Reason::NoLegalPlace, M2, 7, 0)
    );
    assert_eq!(r.after.len(), 1);
}

#[test]
fn a_violation_on_the_top_layer_stays_with_no_higher_layer() {
    let t = tt(partial_m2_m3);
    let n = HandNet {
        id: 5,
        wires: vec![wire(0, M3, pt(50, 50), pt(20_050, 50))],
        vias: vec![via_at(pt(50, 50)), via2_at(pt(50, 50))],
        pins: vec![in_pin(7, 0, 0.0)],
    };
    let out = run(&t, vec![n], &[]);
    let r = &out.nets[0];
    assert_eq!(r.hops, []);
    let layers: Vec<(u16, Reason)> = r.left.iter().map(|l| (l.layer, l.reason)).collect();
    assert_eq!(layers, [(M3, Reason::NoHigherLayer)]);
}

#[test]
fn a_gate_with_no_wire_to_replace_stays_with_no_wire() {
    // The `m2` wire is a stub shorter than a hop.
    let t = tt(|l, a| {
        if l == 2 {
            a.area_ratio = Some(0.1);
        }
    });
    let out = run(&t, vec![column(5, 100)], &[]);
    let r = &out.nets[0];
    assert_eq!(r.hops, []);
    assert_eq!(r.left.len(), 1);
    assert_eq!(r.left[0].reason, Reason::NoWire);
}

#[test]
fn a_cumulative_violation_is_fixed_on_the_layer_below_that_holds_the_area() {
    // Only the cumulative ratio of `m2` has a limit (4); the area is on `m1` and the `m2` is a
    // pad, too short for a hop.
    let t = tt(|l, a| {
        if l == 2 {
            a.cum_area_ratio = Some(4.0);
        }
    });
    let n = HandNet {
        id: 5,
        wires: vec![wire(0, M1, pt(50, 50), pt(10_050, 50))],
        vias: vec![via_at(pt(10_050, 50))],
        pins: vec![in_pin(7, 0, 0.0)],
    };
    let out = run(&t, vec![n], &[]);
    let r = &out.nets[0];
    assert_eq!(r.before.len(), 1);
    assert!(r.after.is_empty() && r.left.is_empty(), "{:?}", r.left);
    assert_eq!(r.hops.len(), 1);
    assert_eq!((r.hops[0].layer, r.hops[0].top), (M1, M2));
    // 100 * (u + 50) / 0.1 / 1e6 plus the `m2` piece (0.04 / 0.1) is 3.92: u = 3470.
    assert_eq!(r.hops[0].at, [pt(3470, 50), pt(3670, 50)]);
}

#[test]
fn the_hops_of_close_nets_do_not_take_the_same_space_and_every_net_is_fixed() {
    let t = tt(partial_m2_m3);
    // Eleven nets 200 apart: their hops on `m3` run in one band, so a net takes its hop only
    // when the neighbours leave the space.
    let nets: Vec<HandNet> = (0..11).map(|k| shifted(k, 200, 10_000)).collect();
    let out = run(&t, nets, &[]);
    assert_eq!(out.nets.len(), 11);
    for r in &out.nets {
        assert!(
            r.after.is_empty() && r.left.is_empty(),
            "net {}: {:?}",
            r.net,
            r.left
        );
        assert_eq!(r.hops.len(), 1);
    }
    assert!(out.rounds > 1, "the hops of neighbours clash in one round");
}

#[test]
fn the_repair_is_the_same_at_one_two_and_eight_threads() {
    let t = tt(partial_m2_m3);
    let make = || -> Vec<HandNet> {
        (0..40)
            .map(|k| shifted(k, 200, 6_000 + 400 * (k % 7)))
            .collect()
    };
    let at = |threads| {
        craft_kernel::run_at(threads, || {
            let out = run(&t, make(), &[]);
            let v: Vec<String> = out
                .nets
                .iter()
                .map(|r| format!("{:?}", (r.net, &r.hops, &r.wires, &r.left, r.after.len())))
                .collect();
            (out.rounds, v)
        })
    };
    let one = at(1).unwrap();
    assert!(one.1.iter().any(|s| s.contains("HopRecord")));
    assert_eq!(one, at(2).unwrap());
    assert_eq!(one, at(8).unwrap());
}

#[test]
fn a_hop_that_would_break_the_layer_above_is_not_made() {
    // The hop wire and its pads on `m3` are 0.03 square microns over a gate of 0.1: 0.3, over
    // the limit 0.2 of `m3`.
    let t = tt(|l, a| match l {
        2 => a.area_ratio = Some(4.0),
        4 => a.area_ratio = Some(0.2),
        _ => {}
    });
    let out = run(&t, vec![column(5, 10_000)], &[]);
    let r = &out.nets[0];
    assert!(r.hops.is_empty() && r.wires.is_empty());
    assert_eq!(r.left.len(), 1);
    assert_eq!(
        (r.left[0].reason, r.left[0].layer),
        (Reason::HopViolates, M2)
    );
}

#[test]
fn a_hop_against_the_direction_of_a_rect_only_layer_is_not_made() {
    let mut t = tt(partial_m2_m3);
    // `m3` runs along x and takes rectangles only: a hop along the `m2` wire is a wire
    // against its direction.
    t.drc.layers[usize::from(M3)].rect_only = true;
    let out = run(&t, vec![column(5, 10_000)], &[]);
    let r = &out.nets[0];
    assert!(r.hops.is_empty() && r.wires.is_empty());
    assert_eq!(r.left.len(), 1);
    assert_eq!((r.left[0].reason, r.left[0].layer), (Reason::WrongWay, M2));
}

#[test]
fn a_hop_that_would_leave_a_branch_open_takes_the_next_position() {
    let mut t = tt(partial_m2_m3);
    // Spacing on `m2` only between different nets, so that the rules do not see the branch.
    let mut rules = antenna_rules(partial_m2_m3);
    rules[2].spacing = vec![Spacing {
        min: 100,
        rule: SpacingRule::Range {
            lo: 0,
            hi: 1_000_000,
            then: RangeThen::None,
        },
    }];
    t.drc = Tech::new(&layers(), &rules, 1000, 10).0;
    // A thin branch of 40 leaves the wire at y 3970, inside the gap the best hop would leave
    // (y 3920 to 4020), and ends in a pin that is no gate: the branch would be open.
    let mut n = column(5, 10_000);
    let thin = path_rect(pt(50, 3_970), pt(1_050, 3_970), 40, (20, 20)).unwrap();
    n.wires.push(Wire::of_seg(
        1,
        M2,
        (pt(50, 3_970), pt(1_050, 3_970)),
        40,
        (20, 20),
        true,
        thin,
    ));
    n.vias.push(via_at(pt(1_050, 3_970)));
    n.pins.push(HandPin {
        inst: 8,
        pin: 0,
        input: true,
        antenna: gate(0.0, 0.0),
        shape: (M1, rect(1_000, 3_920, 1_100, 4_020)),
    });
    let out = run(&t, vec![n], &[]);
    let r = &out.nets[0];
    assert!(r.after.is_empty() && r.left.is_empty(), "{:?}", r.left);
    // The best position 3870 to 4070 is refused; the next one towards the gate is taken.
    assert_eq!(r.hops[0].at, [pt(50, 3_670), pt(50, 3_870)]);
}

#[test]
fn a_gate_in_the_middle_of_a_wire_gets_the_heaviest_branch_cut_and_then_the_far_cut() {
    let t = tt(partial_m2_m3);
    // The gate's via sits half way along a wire of 20 microns: neither tail alone brings
    // the piece under 0.4, so the first hop takes one tail at the via and the second the
    // farthest cut on the other.
    let n = HandNet {
        id: 5,
        wires: vec![wire(0, M2, pt(50, 50), pt(50, 20_050))],
        vias: vec![via_at(pt(50, 10_050))],
        pins: vec![HandPin {
            inst: 7,
            pin: 0,
            input: true,
            antenna: gate(0.1, 0.0),
            shape: (M1, rect(0, 10_000, 100, 10_100)),
        }],
    };
    let out = run(&t, vec![n], &[]);
    let r = &out.nets[0];
    assert!(r.after.is_empty() && r.left.is_empty(), "{:?}", r.left);
    let at: Vec<[Point; 2]> = r.hops.iter().map(|h| h.at).collect();
    assert_eq!(
        at,
        [
            [pt(50, 10_100), pt(50, 10_300)],
            [pt(50, 6_080), pt(50, 6_280)]
        ]
    );
}

#[test]
fn a_hop_is_as_long_as_the_cut_spacing_of_its_two_cuts_needs() {
    let mut t = tt(partial_m2_m3);
    // Cut spacing of 400 between the 50 cuts of `v2`: the cuts of the hop must be 450 apart,
    // where the pads and the spacing of `m2` ask for 200 only.
    let mut rules = antenna_rules(partial_m2_m3);
    rules[3].spacing.push(Spacing {
        min: 400,
        rule: SpacingRule::Cut {
            center_to_center: false,
            same_net: false,
            kind: CutSpacing::Plain,
        },
    });
    t.drc = Tech::new(&layers(), &rules, 1000, 10).0;
    let out = run(&t, vec![column(5, 10_000)], &[]);
    let r = &out.nets[0];
    assert!(r.after.is_empty() && r.left.is_empty(), "{:?}", r.left);
    assert_eq!(r.hops.len(), 1);
    assert_eq!((r.hops[0].layer, r.hops[0].top), (M2, M3));
    assert_eq!(r.hops[0].at, [pt(50, 3_870), pt(50, 4_320)]);
}

/// A table of cut classes on `v2`: one class of 50 by 50 cuts, `space` between two of them.
fn cut_table(rules: &mut [LayerRules], space: i32) {
    let c = CutClassRef {
        class: 0,
        edge: None,
    };
    rules[3].cut_classes = vec![CutClass {
        name: "sq".to_owned(),
        width: 50,
        length: None,
        cuts: None,
    }];
    rules[3].cut_spacing_tables = vec![CutSpacingTable {
        same_mask: false,
        default: Some(0),
        same: Some(CutSameKind::Net),
        layer: None,
        center_to_center: Vec::new(),
        center_and_edge: None,
        prl: None,
        cols: vec![c],
        rows: vec![c],
        entries: vec![CutTableEntry {
            spacing1: Some(space),
            spacing2: Some(space),
        }],
    }];
}

#[test]
fn a_hop_is_as_long_as_the_cut_class_table_of_its_cuts_needs() {
    let mut t = tt(partial_m2_m3);
    // 400 between cuts of one net, as a table of cut classes: the cuts are 450 apart.
    let mut rules = antenna_rules(partial_m2_m3);
    cut_table(&mut rules, 400);
    t.drc = Tech::new(&layers(), &rules, 1000, 10).0;
    let out = run(&t, vec![column(5, 10_000)], &[]);
    let r = &out.nets[0];
    assert!(r.after.is_empty() && r.left.is_empty(), "{:?}", r.left);
    assert_eq!(r.hops[0].at, [pt(50, 3_870), pt(50, 4_320)]);
}

#[test]
fn a_via_of_two_cuts_is_spaced_cut_to_cut_by_the_table_and_not_as_one_box() {
    let mut t = tt(partial_m2_m3);
    // Two cuts of one via, 60 apart, and 60 between cuts of a net. The nearest cuts of two
    // vias are 60 apart when the vias are 220 apart (the union of the cuts is 160 long); a
    // test of the union box, which is of no class, would take 200.
    let mut rules = antenna_rules(partial_m2_m3);
    cut_table(&mut rules, 60);
    t.drc = Tech::new(&layers(), &rules, 1000, 10).0;
    t.hops[2] = Some(HopVia {
        lib: 7,
        bottom: 2,
        top: 4,
        shapes: vec![
            (2, rect(-50, -50, 50, 50)),
            (3, rect(-25, -50, 25, 0)),
            (3, rect(-25, 60, 25, 110)),
            (4, rect(-50, -50, 50, 50)),
        ],
    });
    let out = run(&t, vec![column(5, 10_000)], &[]);
    let r = &out.nets[0];
    assert!(r.after.is_empty() && r.left.is_empty(), "{:?}", r.left);
    assert_eq!(r.hops[0].at, [pt(50, 3_870), pt(50, 4_090)]);
}

#[test]
fn a_partial_hop_tries_further_along_the_wire_when_the_nearest_position_is_blocked() {
    let t = tt(partial_m2_m3);
    // The gate is half way along a wire of 20 microns (see the test above). Metal of another
    // net on `m3` up to y 10400. The nearest hop of the upper tail (10100 to 10300) meets it
    // and so do the next two (10300 to 10500, 10500 to 10700: the pad of the via starts 50
    // below the hop and is 50 from the block); the fourth position, 10700 to 10900, is free.
    let n = HandNet {
        id: 5,
        wires: vec![wire(0, M2, pt(50, 50), pt(50, 20_050))],
        vias: vec![via_at(pt(50, 10_050))],
        pins: vec![HandPin {
            inst: 7,
            pin: 0,
            input: true,
            antenna: gate(0.1, 0.0),
            shape: (M1, rect(0, 10_000, 100, 10_100)),
        }],
    };
    let block = Shape {
        layer: M3,
        owner: Owner::Net(99),
        rect: rect(0, 10_000, 100, 10_400),
        class: Class::Routed,
        mask: None,
    };
    let out = run(&t, vec![n], &[block]);
    let r = &out.nets[0];
    assert!(r.after.is_empty() && r.left.is_empty(), "{:?}", r.left);
    let at: Vec<[Point; 2]> = r.hops.iter().map(|h| h.at).collect();
    assert_eq!(
        at,
        [
            [pt(50, 10_700), pt(50, 10_900)],
            [pt(50, 9_600), pt(50, 9_800)]
        ]
    );
}

/// The cut shapes (layer 3) of a via record.
fn cut_of(shapes: &[(u16, Rect)]) -> Vec<(u16, Rect)> {
    shapes.iter().filter(|s| s.0 == 3).copied().collect()
}

/// `column` with a via to `m3` at `(50, y)`.
fn column_with_via_at(id: u32, y: i32) -> HandNet {
    let mut n = column(id, 10_000);
    n.vias.push(via2_at(pt(50, y)));
    n
}

#[test]
fn a_hop_end_on_a_via_the_net_has_uses_it_and_adds_none() {
    // The hop of this net ends at (50, 4030), where the net has a via to `m3`.
    let t = tt(partial_m2_m3);
    let out = run(&t, vec![column_with_via_at(5, 4030)], &[]);
    let r = &out.nets[0];
    assert!(r.left.is_empty() && r.after.is_empty(), "{:?}", r.left);
    assert_eq!(r.hops.len(), 1);
    assert_eq!(r.hops[0].at, [pt(50, 3830), pt(50, 4030)]);
    // One via is added, at the other end: no second record of the via the net has.
    assert_eq!(r.vias.len(), 1);
    assert_eq!(r.vias[0].at, pt(50, 3830));
}

#[test]
fn a_hop_end_that_overlaps_a_cut_of_the_net_in_part_is_not_made() {
    let t = tt(partial_m2_m3);
    // A via of the net at (50, 4100) with a cut of 100: it overlaps the cut at (50, 4070) of the
    // best hop in part, and no hop end may merge with it.
    let mut n = column(5, 10_000);
    let big = |l: u16, d: i32| (l, rect(50 - d, 4100 - d, 50 + d, 4100 + d));
    n.vias.push(vec![big(2, 50), big(3, 50), big(4, 50)]);
    let existing = cut_of(&n.vias[1]);
    let out = run(&t, vec![n], &[]);
    let r = &out.nets[0];
    assert!(!r.hops.is_empty(), "{:?}", r.left);
    for v in &r.vias {
        for c in cut_of(&v.shapes) {
            for e in &existing {
                let (a, b) = (c.1, e.1);
                let apart =
                    a.hi.x < b.lo.x || b.hi.x < a.lo.x || a.hi.y < b.lo.y || b.hi.y < a.lo.y;
                assert!(apart || a == b, "{a:?} meets {b:?}");
            }
        }
    }
    // The far end of the best position would sit on the part-overlapping cut: it moved.
    assert_ne!(r.hops[0].at[1], pt(50, 4070));
}

#[test]
fn a_hop_end_on_a_cut_of_a_pin_of_the_net_is_not_made() {
    let t = tt(partial_m2_m3);
    // The best hop ends at (50, 4070); a pin of the net has a cut of the same place in its port.
    let mut n = column(5, 10_000);
    n.pins.push(HandPin {
        inst: 8,
        pin: 0,
        input: true,
        antenna: gate(0.0, 0.0),
        shape: (3, rect(25, 4045, 75, 4095)),
    });
    let out = run(&t, vec![n], &[]);
    let r = &out.nets[0];
    assert!(!r.hops.is_empty(), "{:?}", r.left);
    for v in &r.vias {
        for c in cut_of(&v.shapes) {
            let b = rect(25, 4045, 75, 4095);
            let apart =
                c.1.hi.x < b.lo.x || b.hi.x < c.1.lo.x || c.1.hi.y < b.lo.y || b.hi.y < c.1.lo.y;
            assert!(apart, "{:?} meets the cut of the pin", c.1);
        }
    }
    assert_ne!(r.hops[0].at[1], pt(50, 4070));
}

#[test]
fn a_hop_against_the_wiring_of_another_net_is_made_when_conflicts_are_allowed_and_is_held() {
    let t = tt(partial_m2_m3);
    let w = wall(Owner::Net(99), Class::Routed);
    let out = run_with_opts(&t, vec![column(5, 10_000)], &[w], &WIRING);
    let r = &out.nets[0];
    assert!(r.left.is_empty(), "{:?}", r.left);
    assert_eq!(r.hops.len(), 1);
    assert!(r.hops[0].forced);
    assert_eq!(r.after, []);
    // The held metal is the hop wire on `m3` and the two vias, not the rest of the `m2` wire.
    let held = out.held();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].net, 5);
    let wires: Vec<(u16, Point, Point)> =
        held[0].wires.iter().map(|w| (w.layer, w.a, w.b)).collect();
    assert_eq!(wires, [(M3, r.hops[0].at[0], r.hops[0].at[1])]);
    assert_eq!(held[0].vias.len(), 2);
    let shapes = held[0].shapes();
    assert!(shapes.contains(&(M3, held[0].wires[0].rect)));
    assert_eq!(shapes.len(), 1 + 2 * 3);
}

#[test]
fn the_search_without_conflicts_comes_first_and_a_legal_hop_is_not_forced() {
    let t = tt(partial_m2_m3);
    let out = run_with_opts(&t, vec![column(5, 10_000)], &[], &WIRING);
    let r = &out.nets[0];
    assert_eq!(r.hops.len(), 1);
    assert!(!r.hops[0].forced);
    // The hop is the one of the plain run.
    assert_eq!(r.hops[0].at, [pt(50, 3870), pt(50, 4070)]);
}

#[test]
fn a_hop_never_conflicts_with_a_pin_supply_wiring_or_an_obstruction() {
    let t = tt(partial_m2_m3);
    for (owner, class) in [
        (Owner::Net(99), Class::Fixed),
        (Owner::Net(99), Class::Special),
        (Owner::Obstruction(0), Class::Fixed),
    ] {
        let out = run_with_opts(&t, vec![column(5, 10_000)], &[wall(owner, class)], &WIRING);
        let r = &out.nets[0];
        assert!(r.hops.is_empty(), "{class:?}");
        assert_eq!(r.left[0].reason, Reason::NoLegalPlace, "{class:?}");
        assert_eq!(out.held(), vec![]);
    }
}

#[test]
fn a_net_in_the_avoid_list_takes_no_hop_that_conflicts() {
    let t = tt(partial_m2_m3);
    let w = wall(Owner::Net(99), Class::Routed);
    let opts = Options {
        conflicts: Conflicts::Wiring,
        avoid: &[5],
        carried: &[],
    };
    let out = run_with_opts(&t, vec![column(5, 10_000)], &[w], &opts);
    let r = &out.nets[0];
    assert_eq!(r.hops, vec![]);
    assert_eq!(r.left[0].reason, Reason::NoLegalPlace);
}

/// A held wire of net `net` on `m3` over `r`, as an earlier round leaves it.
fn held_wire(net: u32, r: Rect) -> HeldHops {
    HeldHops {
        net,
        wires: vec![NewWire {
            layer: M3,
            a: pt(r.lo.x, r.lo.y),
            b: pt(r.hi.x, r.hi.y),
            width: 100,
            ext_a: None,
            ext_b: None,
            rect: r,
            hop: true,
        }],
        vias: Vec::new(),
    }
}

#[test]
fn a_hop_never_conflicts_with_the_held_hops_of_the_rounds_before() {
    // The wall of net 99 is a hop of an earlier round, held in this one: the hop of net 5 may
    // break no rule against it, so the gate has no place. The same wall as plain wiring gets the
    // hop (`a_hop_against_the_wiring_of_another_net_is_made_when_conflicts_are_allowed_and_is_held`).
    let t = tt(partial_m2_m3);
    let w = wall(Owner::Net(99), Class::Routed);
    let carried = [held_wire(99, w.rect)];
    let opts = Options {
        conflicts: Conflicts::Wiring,
        avoid: &[],
        carried: &carried,
    };
    let out = run_with_opts(&t, vec![column(5, 10_000)], &[w], &opts);
    let r = &out.nets[0];
    assert_eq!(r.hops, vec![]);
    assert_eq!(r.left[0].reason, Reason::NoLegalPlace);
}

fn via_with_pad(at: Point, layer: u16, r: Rect) -> NewVia {
    NewVia {
        lib: 0,
        at,
        shapes: vec![(layer, r)],
    }
}

#[test]
fn the_held_hops_of_the_rounds_before_join_those_of_the_round_in_net_order() {
    let a = held_wire(3, rect(0, 0, 100, 500));
    let b = held_wire(9, rect(0, 0, 100, 700));
    let c = held_wire(5, rect(300, 0, 400, 500));
    let joined = join_held(&[a.clone(), b.clone()], vec![c.clone()]);
    assert_eq!(joined, [a, c, b]);
}

#[test]
fn a_net_with_hops_before_and_now_holds_both() {
    let mut old = held_wire(5, rect(0, 0, 100, 500));
    old.vias
        .push(via_with_pad(pt(50, 0), M3, rect(0, 0, 100, 100)));
    let mut new = held_wire(5, rect(300, 0, 400, 500));
    // A via that the net had and the new hop uses: held once.
    new.vias
        .push(via_with_pad(pt(50, 0), M3, rect(0, 0, 100, 100)));
    new.vias
        .push(via_with_pad(pt(350, 0), M3, rect(300, 0, 400, 100)));
    let joined = join_held(&[old.clone()], vec![new]);
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].wires.len(), 2);
    assert_eq!(joined[0].vias.len(), 2);
    assert!(joined[0].wires.contains(&old.wires[0]));
}

#[test]
fn a_new_via_on_a_held_wire_of_the_net_drops_that_hop_and_no_other_of_the_net() {
    // The new hop may have cut the first earlier wire: its pad lies on it, so that wire and the
    // via at its end are not held. The second earlier hop of the net is as it was.
    let (a, b) = (rect(0, 0, 100, 500), rect(1000, 0, 1100, 500));
    let mut old = held_wire(5, a);
    old.wires.extend(held_wire(5, b).wires);
    let (va, vb) = (
        via_with_pad(pt(0, 0), M3, rect(0, 0, 100, 100)),
        via_with_pad(pt(1000, 0), M3, rect(1000, 0, 1100, 100)),
    );
    old.vias = vec![va.clone(), vb.clone()];
    let mut new = held_wire(5, rect(300, 0, 400, 500));
    new.vias
        .push(via_with_pad(pt(50, 250), M3, rect(0, 200, 100, 300)));
    let joined = join_held(&[old.clone()], vec![new.clone()]);
    assert_eq!(joined.len(), 1);
    assert!(!joined[0].wires.contains(&old.wires[0]));
    assert!(joined[0].wires.contains(&old.wires[1]));
    assert!(joined[0].wires.contains(&new.wires[0]));
    assert!(!joined[0].vias.contains(&va));
    assert!(joined[0].vias.contains(&vb));
    assert!(joined[0].vias.contains(&new.vias[0]));
}

#[test]
fn a_hop_never_conflicts_with_a_piece_of_a_held_wire() {
    // The wire of the hop was written back in two pieces: neither is the held rectangle, both lie
    // in it, and they are as much in the way as the wire.
    let t = tt(partial_m2_m3);
    let w = wall(Owner::Net(99), Class::Routed);
    let carried = [held_wire(99, w.rect)];
    let piece = |lo: i32, hi: i32| Shape {
        rect: rect(0, lo, 100, hi),
        ..wall(Owner::Net(99), Class::Routed)
    };
    let pieces = [piece(0, 5_000), piece(5_000, 10_100)];
    let opts = Options {
        conflicts: Conflicts::Wiring,
        avoid: &[],
        carried: &carried,
    };
    let out = run_with_opts(&t, vec![column(5, 10_000)], &pieces, &opts);
    let r = &out.nets[0];
    assert_eq!(r.hops, vec![]);
    assert_eq!(r.left[0].reason, Reason::NoLegalPlace);
}

#[test]
fn a_rule_that_only_the_net_itself_breaks_is_never_excused() {
    // A minimum area on `m3` that no hop reaches: every hop breaks it, and only against its own
    // net. The wall of another net on `m3` leaves no legal place, so the second search runs, and
    // it must refuse the hop all the same. Without the rule the same wall gets a hop
    // (`a_hop_against_the_wiring_of_another_net_is_made_when_conflicts_are_allowed_and_is_held`).
    let t = tt_with(partial_m2_m3, |r| r[usize::from(M3)].area_um2 = Some(1.5));
    let w = wall(Owner::Net(99), Class::Routed);
    let out = run_with_opts(&t, vec![column(5, 10_000)], &[w], &WIRING);
    let r = &out.nets[0];
    assert_eq!(r.hops, vec![]);
    assert_eq!(r.left.len(), 1);
    assert_eq!(r.left[0].reason, Reason::NoLegalPlace);
    assert_eq!(out.held(), vec![]);
}

/// Columns 150 apart keep the spacing of `m2` (40 here) and break that of `m3` (100) with their
/// hops.
fn narrow_m2() -> Tt {
    tt_with(partial_m2_m3, |r| r[usize::from(M2)].spacing[0].min = 40)
}

/// The wire of each hop of an outcome: net and rectangle on `m3`.
fn hop_rects(out: &Outcome) -> Vec<(u32, Rect)> {
    out.held()
        .iter()
        .flat_map(|h| h.wires.iter().map(|w| (h.net, w.rect)))
        .collect()
}

/// True when the rectangles of two nets that are closer than the spacing 100 on `m3` meet in
/// both directions: a rule between two hops.
fn hops_clash(a: Rect, b: Rect) -> bool {
    let gap = |lo0: i32, hi0: i32, lo1: i32, hi1: i32| (lo1 - hi0).max(lo0 - hi1).max(0);
    gap(a.lo.x, a.hi.x, b.lo.x, b.hi.x) < 100 && gap(a.lo.y, a.hi.y, b.lo.y, b.hi.y) < 100
}

/// Walls of another net along the columns of `shifted` nets 0 to `n`.
fn walls_at(step: i32, n: i32) -> Vec<Shape> {
    (0..n)
        .map(|k| Shape {
            layer: M3,
            owner: Owner::Net(99),
            rect: rect(step * k, 0, step * k + 100, 10_100),
            class: Class::Routed,
            mask: None,
        })
        .collect()
}

#[test]
fn a_hop_of_the_run_is_never_in_the_way_of_a_later_hop_that_conflicts() {
    // Two columns 150 apart, each with a wall of another net on `m3` along it: both need the
    // second search, and the hops of the columns would sit 50 apart where both want the same
    // place. The second one is planned against the store with the first one in it and its place
    // is taken by the hop of the run, so it hops elsewhere along the wire.
    let t = narrow_m2();
    let nets = vec![shifted(0, 150, 10_000), shifted(1, 150, 10_000)];
    let out = run_with_opts(&t, nets, &walls_at(150, 2), &WIRING);
    let hops = hop_rects(&out);
    assert_eq!(
        hops.len(),
        2,
        "{:?}",
        out.nets.iter().map(|r| &r.left).collect::<Vec<_>>()
    );
    assert!(out.nets.iter().all(|r| r.hops[0].forced));
    assert!(!hops_clash(hops[0].1, hops[1].1), "{hops:?}");
}

#[test]
fn the_hops_of_one_run_are_the_same_at_any_thread_count_and_never_clash() {
    let t = narrow_m2();
    let at = |threads| {
        craft_kernel::run_at(threads, || {
            let nets: Vec<HandNet> = (0..3).map(|k| shifted(k, 150, 10_000)).collect();
            let out = run_with_opts(&t, nets, &walls_at(150, 3), &WIRING);
            let summary: Vec<_> = out
                .nets
                .iter()
                .map(|r| (r.net, r.hops.clone(), r.left.len(), r.wires.clone()))
                .collect();
            (summary, out.held())
        })
        .unwrap()
    };
    let one = at(1);
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
    let rects: Vec<Rect> = one
        .1
        .iter()
        .flat_map(|h| h.wires.iter().map(|w| w.rect))
        .collect();
    assert_eq!(rects.len(), 3);
    for (i, a) in rects.iter().enumerate() {
        for b in &rects[i + 1..] {
            assert!(!hops_clash(*a, *b), "{rects:?}");
        }
    }
}

#[test]
fn the_via_a_hop_ends_on_is_held_with_the_hop_whether_the_net_had_it_or_not() {
    // The net has a `v2` at (50, 4030), where its hop ends: the hop uses it and
    // adds one via only, and both are held, or the end of the held wire would float when the net
    // is routed again.
    let t = tt(partial_m2_m3);
    let out = run_with_opts(&t, vec![column_with_via_at(5, 4030)], &[], &WIRING);
    let r = &out.nets[0];
    assert_eq!(r.hops.len(), 1, "{r:?}");
    let held = out.held();
    assert_eq!(held[0].vias.len(), 2, "{:?}", held[0].vias);
    assert_eq!(r.vias.len(), 1, "{:?}", r.vias);
    let ends: Vec<Point> = held[0].vias.iter().map(|v| v.at).collect();
    assert!(
        ends.contains(&r.hops[0].at[0]) && ends.contains(&r.hops[0].at[1]),
        "{ends:?}"
    );
}
