//! Antenna diodes on hand-made nets: how many diodes per partial net, where they are wanted,
//! what is left, and the same result at any thread count.
//!
//! Layers: `m1` (0), `v1` (1), `m2` (2), `v2` (3), `m3` (4), 1000 DBU per micron. A gate is a
//! 100 by 100 pad on `m1` of 0.1 square microns, joined by a via to a vertical `m2` wire of
//! width 100. Partial area ratio limit on `m2`: 4 plain, `4 + 36 d` with diffusion `d`.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "small hand-made numbers"
)]

use craft_core::geom::{Point, Rect};
use craft_db::library::{
    AntennaRatio, AntennaRules, Direction, Layer, LayerArea, LayerKind, LayerRules, PinAntenna,
    PinAntennaModel, Spacing, SpacingRule,
};
use craft_kernel::Job;
use sc_drc::antenna::net::{PinRef, Row};
use sc_drc::antenna::{AntennaTech, Dropped, Nets};
use sc_drc::shape::rect;
use sc_route::diodes::{DiodeCell, NetPlan, Reason, plan};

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

fn tech(diff: &[(f64, f64)]) -> AntennaTech {
    tech_by(diff, diff)
}

/// The same with a diffusion ratio of its own on `m2` and on `m3`.
fn tech_by(diff2: &[(f64, f64)], diff3: &[(f64, f64)]) -> AntennaTech {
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
        if l == 2 || l == 4 {
            a.area_ratio = Some(4.0);
            a.diff_area_ratio = Some(AntennaRatio::Pwl(
                if l == 2 { diff2 } else { diff3 }.to_vec(),
            ));
        }
        rules[l].antenna.push(a);
    }
    AntennaTech::new(&layers(), &rules, 1000).0
}

fn gate() -> PinAntenna {
    let mut a = PinAntenna::default();
    let mut m = PinAntennaModel::new(1);
    m.gate_area.push(LayerArea {
        layer: None,
        area_um2: 0.1,
    });
    a.models.push(m);
    a
}

struct Net {
    id: u32,
    /// The instance rows of the gates and the `y` of their pads.
    gates: Vec<(u32, i32)>,
    wires: Vec<(u16, Rect)>,
    antenna: PinAntenna,
}

struct Hand(Vec<Net>);

fn net(id: u32, gates: &[(u32, i32)], len: i32) -> Net {
    let mut wires = vec![(2, rect(0, 0, 100, len + 100))];
    for &(_, y) in gates {
        wires.push((0, rect(0, y, 100, y + 100)));
        wires.push((1, rect(25, y + 25, 75, y + 75)));
        wires.push((2, rect(0, y, 100, y + 100)));
    }
    Net {
        id,
        gates: gates.to_vec(),
        wires,
        antenna: gate(),
    }
}

impl Nets for Hand {
    fn count(&self) -> usize {
        self.0.iter().map(|n| n.id as usize + 1).max().unwrap_or(0)
    }
    fn cost(&self, n: usize) -> u32 {
        self.0
            .iter()
            .find(|x| x.id as usize == n)
            .map_or(0, |x| 10 + x.gates.len() as u32)
    }
    fn load<'a>(
        &'a self,
        n: usize,
        pins: &mut Vec<PinRef<'a>>,
        shapes: &mut Vec<(u16, Rect)>,
        _: &mut Dropped,
    ) -> &'a [(u16, Rect)] {
        let Some(net) = self.0.iter().find(|x| x.id as usize == n) else {
            return &[];
        };
        for (k, &(inst, y)) in net.gates.iter().enumerate() {
            shapes.push((0, rect(0, y, 100, y + 100)));
            pins.push(PinRef {
                inst,
                pin: 0,
                antenna: &net.antenna,
                input: true,
                shapes: (k as u32, k as u32 + 1),
            });
        }
        &net.wires
    }
    fn has_io_pin(&self, _: usize) -> bool {
        false
    }
    fn net_name(&self, n: usize) -> String {
        format!("n{n}")
    }
    fn pin_name(&self, inst: u32, _: u16) -> String {
        format!("g{inst}")
    }
    fn left_name(&self, _: sc_drc::antenna::Left, inst: u32, _: u32) -> String {
        format!("g{inst}")
    }
}

fn violating(h: &Hand, t: &AntennaTech) -> Vec<Row> {
    sc_drc::antenna::check_nets(h, t, 5, false, &Job::default())
        .unwrap()
        .rows
}

fn run(h: &Hand, t: &AntennaTech, diff: f64) -> Vec<NetPlan> {
    let rows = violating(h, t);
    plan(
        h,
        t,
        DiodeCell { diff_um2: diff },
        5,
        &rows,
        &Job::default(),
    )
    .unwrap()
}

fn linear() -> Vec<(f64, f64)> {
    vec![(0.0, 4.0), (1.0, 40.0)]
}

#[test]
fn one_gate_gets_one_diode_at_its_pad_on_the_layer_of_the_violation() {
    // The ratio is 8 on m2 (limit 4); one diode of 0.25 raises the limit to 13.
    let h = Hand(vec![net(1, &[(7, 0)], 7_900)]);
    let t = tech(&linear());
    let p = run(&h, &t, 0.25);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].net, 1);
    assert_eq!(p[0].left.len(), 0);
    assert_eq!(p[0].diodes.len(), 1);
    let d = p[0].diodes[0];
    assert_eq!(
        (d.net, d.inst, d.pin, d.layer, d.at),
        (1, 7, 0, 2, pt(50, 50))
    );
}

#[test]
fn two_gates_in_one_piece_share_one_diode() {
    // Two gates (0.2 square microns) on one wire: ratio 8 for both rows.
    let h = Hand(vec![net(1, &[(9, 15_800), (4, 0)], 15_900)]);
    let t = tech(&linear());
    let p = run(&h, &t, 0.25);
    assert_eq!(p[0].diodes.len(), 1);
    // The worst rows tie: the gate with the lower instance row serves.
    assert_eq!(p[0].diodes[0].inst, 4);
    assert_eq!(p[0].left.len(), 0);
}

#[test]
fn a_gate_that_one_diode_does_not_fix_gets_two() {
    // Ratio 20: one diode gives the limit 13, two give 22 (21.56 with the margin).
    let h = Hand(vec![net(1, &[(7, 0)], 19_900)]);
    let t = tech(&linear());
    let p = run(&h, &t, 0.25);
    assert_eq!(p[0].diodes.len(), 2);
    assert!(p[0].diodes.iter().all(|d| d.inst == 7 && d.layer == 2));
    assert_eq!(p[0].left.len(), 0);
    // One diode of 0.5 does it.
    assert_eq!(run(&h, &t, 0.5)[0].diodes.len(), 1);
}

#[test]
fn a_ratio_within_the_margin_of_the_limit_is_not_fixed_and_gets_one_more_diode() {
    // Ratio 21.8: two diodes give the limit 22, but 98 percent of it is 21.56.
    let h = Hand(vec![net(1, &[(7, 0)], 21_700)]);
    let t = tech(&linear());
    let p = run(&h, &t, 0.25);
    assert_eq!(p[0].diodes.len(), 3);
    assert_eq!(p[0].left.len(), 0);
}

#[test]
fn a_diode_joins_at_the_lowest_layer_of_the_gate_that_is_over_its_limit_and_serves_the_higher_rows()
{
    // `m2` has the ratio 8 and `m3` the ratio 12, both over the limit 4. The worse row is on
    // `m3`, but the diode joins at `m2`, where its diffusion counts for both layers: one diode
    // (limit 13 on both) fixes the gate.
    let mut n = net(1, &[(7, 0)], 7_900);
    n.wires.push((3, rect(25, 7_925, 75, 7_975)));
    n.wires.push((4, rect(0, 7_900, 12_000, 8_000)));
    let h = Hand(vec![n]);
    let t = tech(&linear());
    let p = run(&h, &t, 0.25);
    let layers: Vec<u16> = p[0].diodes.iter().map(|d| d.layer).collect();
    assert_eq!(layers, [2]);
    assert_eq!(p[0].left.len(), 0);
}

#[test]
fn a_diode_that_lowers_one_row_of_a_gate_stays_and_the_row_it_cannot_lower_is_left() {
    // `m3` (ratio 12, the worse row) has a flat diffusion limit; `m2` (ratio 8) has a rising one.
    // The first diode joins at `m2` and fixes that row, so it stays although the `m3` row it was
    // chosen for did not change. The second diode would join at `m3`, lowers nothing and is taken
    // back; the gate is left on `m3` with the reason `no_effect`.
    let mut n = net(1, &[(7, 0)], 7_900);
    n.wires.push((3, rect(25, 7_925, 75, 7_975)));
    n.wires.push((4, rect(0, 7_900, 12_000, 8_000)));
    let h = Hand(vec![n]);
    let t = tech_by(&linear(), &[(0.0, 4.0), (1.0, 4.0)]);
    let p = run(&h, &t, 0.25);
    assert_eq!(p[0].diodes.len(), 1);
    assert_eq!((p[0].diodes[0].inst, p[0].diodes[0].layer), (7, 2));
    assert_eq!(p[0].left.len(), 1);
    let l = p[0].left[0];
    assert_eq!((l.inst, l.layer, l.reason), (7, 4, Reason::NoEffect));
}

#[test]
fn a_gate_that_needs_more_than_the_bound_of_diodes_is_left_as_too_many() {
    // Ratio 8 over the limit 4; a diode of 0.001 square microns adds 0.036 to the limit, so
    // `MAX_PER_GATE` diodes are not enough.
    let h = Hand(vec![net(1, &[(7, 0)], 7_900)]);
    let t = tech(&linear());
    let p = run(&h, &t, 0.001);
    assert_eq!(p[0].diodes.len(), sc_route::diodes::MAX_PER_GATE);
    assert_eq!(p[0].left.len(), 1);
    let l = p[0].left[0];
    assert_eq!(
        (l.net, l.inst, l.layer, l.reason),
        (1, 7, 2, Reason::TooMany)
    );
}

#[test]
fn a_rule_that_diffusion_does_not_relieve_leaves_the_gate_with_its_reason_and_no_diode() {
    let h = Hand(vec![net(1, &[(7, 0)], 7_900)]);
    let t = tech(&[(0.0, 4.0), (1.0, 4.0)]);
    let p = run(&h, &t, 0.25);
    assert_eq!(p[0].diodes.len(), 0);
    assert_eq!(p[0].left.len(), 1);
    let l = p[0].left[0];
    assert_eq!(
        (l.net, l.inst, l.layer, l.reason),
        (1, 7, 2, Reason::NoEffect)
    );
}

#[test]
fn nets_without_a_violation_have_no_plan() {
    let h = Hand(vec![net(1, &[(7, 0)], 300)]);
    let t = tech(&linear());
    assert_eq!(violating(&h, &t).len(), 0);
    assert_eq!(run(&h, &t, 0.25).len(), 0);
}

#[test]
fn the_plans_are_the_same_at_one_two_and_eight_threads() {
    let h = Hand(
        (0..40)
            .map(|k| net(k + 1, &[(100 + k, 0)], 6_000 + 1_000 * (k as i32 % 9)))
            .collect(),
    );
    let t = tech(&linear());
    let at = |n| craft_kernel::run_at(n, || format!("{:?}", run(&h, &t, 0.25))).unwrap();
    let one = at(1);
    assert!(one.contains("Diode"));
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}
