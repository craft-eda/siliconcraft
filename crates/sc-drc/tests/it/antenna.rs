//! The antenna check: hand-made nets with exact ratios, one rule kind at a time.
//!
//! Layers: `m1` (0), `v1` (1), `m2` (2), 1000 DBU per micron. The gate pin has the gate area
//! 0.1 square microns unless a test says otherwise, and a 100 by 100 shape at the origin of
//! `m1` that every wire of the tests covers.

use craft_core::geom::Rect;
use craft_core::id::LayerId;
use craft_db::library::{
    AntennaFactor, AntennaRatio, AntennaRules, LayerArea, LayerRules, PinAntenna, PinAntennaModel,
};
use sc_drc::antenna::{
    AntennaTech, Dropped, Kind, Left, NetInput, NetStats, Nets, PinRef, Row, check_nets,
    violations_of,
};
use sc_drc::codes;
use sc_drc::shape::rect;

use crate::common::layers;

const M1: u16 = 0;
const V1: u16 = 1;
const M2: u16 = 2;

fn tech(f: impl FnOnce(&mut [LayerRules])) -> (AntennaTech, Vec<craft_api::diag::Diagnostic>) {
    let mut rules = vec![LayerRules::default(); 3];
    f(&mut rules);
    AntennaTech::new(&layers(), &rules, 1000)
}

fn rule(oxide: u8) -> AntennaRules {
    AntennaRules {
        oxide,
        ..AntennaRules::default()
    }
}

fn thick(r: &mut [LayerRules], l: usize, um: f64) {
    r[l].thickness_um = Some(um);
}

fn gate_pin(gate: f64, diff: f64) -> PinAntenna {
    let mut a = PinAntenna::default();
    let mut m = PinAntennaModel::new(1);
    m.gate_area.push(LayerArea {
        layer: None,
        area_um2: gate,
    });
    a.models.push(m);
    if diff > 0.0 {
        a.diff_area.push(LayerArea {
            layer: None,
            area_um2: diff,
        });
    }
    a
}

fn pin_shape() -> (u16, Rect) {
    (M1, rect(0, 0, 100, 100))
}

/// The rows and statistics of one net with one input pin `antenna`.
fn run(t: &AntennaTech, wires: &[(u16, Rect)], antenna: &PinAntenna) -> (Vec<Row>, NetStats) {
    let shapes = [pin_shape()];
    let pins = [PinRef {
        inst: 7,
        pin: 3,
        antenna,
        input: true,
        shapes: (0, 1),
    }];
    let input = NetInput {
        net: 5,
        wires,
        pins: &pins,
        pin_shapes: &shapes,
    };
    let mut rows = Vec::new();
    let stats = sc_drc::antenna::net::check_net(t, &input, &mut rows);
    (rows, stats)
}

fn on(rows: &[Row], layer: u16) -> Row {
    let r: Vec<&Row> = rows.iter().filter(|r| r.layer == layer).collect();
    assert_eq!(r.len(), 1, "rows on layer {layer}: {rows:?}");
    *r[0]
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} != {b}");
}

/// A wire of 0.3 square microns over the pin shape.
fn small_m1() -> (u16, Rect) {
    (M1, rect(0, 0, 1000, 300))
}

#[test]
fn a_plain_area_ratio_above_its_limit_is_a_violation_with_its_exact_ratio() {
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.area_ratio = Some(4.0);
        r[0].antenna.push(a);
    });
    let (rows, stats) = run(&t, &[(M1, rect(0, 0, 1000, 500))], &gate_pin(0.1, 0.0));
    assert!(stats.has_gate);
    let row = on(&rows, M1);
    near(row.par.actual, 5.0);
    near(row.par.limit, 4.0);
    assert_eq!((row.net, row.oxide, row.inst, row.pin), (5, 1, 7, 3));
    near(row.gate_um2, 0.1);
    let v = violations_of(&row, false);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].0, Kind::PartialArea);
    assert_eq!(v[0].0.code().as_str(), "DRC0201");
    // At the limit is no violation.
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.area_ratio = Some(5.0);
        r[0].antenna.push(a);
    });
    let (rows, _) = run(&t, &[(M1, rect(0, 0, 1000, 500))], &gate_pin(0.1, 0.0));
    assert!(!on(&rows, M1).violated());
}

#[test]
fn a_diffuse_only_factor_applies_with_diffusion_only() {
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.area_ratio = Some(100.0);
        a.diff_area_ratio = Some(AntennaRatio::Value(7.0));
        a.area_factor = Some(AntennaFactor {
            value: 2.0,
            diffuse_only: true,
        });
        r[0].antenna.push(a);
    });
    let wire = [(M1, rect(0, 0, 1000, 500))];
    let (rows, _) = run(&t, &wire, &gate_pin(0.1, 0.0));
    near(on(&rows, M1).par.actual, 5.0);
    let (rows, _) = run(&t, &wire, &gate_pin(0.1, 0.02));
    let r = on(&rows, M1);
    near(r.par.actual, 10.0);
    near(r.par.limit, 7.0);
    assert!(r.violated());
    // Without DIFFUSEONLY the factor applies to both.
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.area_ratio = Some(100.0);
        a.area_factor = Some(AntennaFactor {
            value: 2.0,
            diffuse_only: false,
        });
        r[0].antenna.push(a);
    });
    let (rows, _) = run(&t, &wire, &gate_pin(0.1, 0.0));
    near(on(&rows, M1).par.actual, 10.0);
}

#[test]
fn a_pwl_limit_is_linear_between_points_and_continues_the_last_segment_beyond_them() {
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.diff_area_ratio = Some(AntennaRatio::Pwl(vec![(0.02, 3.0), (0.1, 7.0)]));
        r[0].antenna.push(a);
    });
    let wire = [(M1, rect(0, 0, 1000, 500))];
    // The slope is 50 per square micron.
    for (diff, limit) in [(0.02, 3.0), (0.06, 5.0), (0.1, 7.0), (0.5, 27.0)] {
        let (rows, _) = run(&t, &wire, &gate_pin(0.1, diff));
        near(on(&rows, M1).par.limit, limit);
    }
    // Without diffusion and without a plain limit the limit is the table at 0.
    let (rows, _) = run(&t, &wire, &gate_pin(0.1, 0.0));
    near(on(&rows, M1).par.limit, 2.0);
    // A table of one point is flat, and the second segment is the last one of three points.
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.diff_area_ratio = Some(AntennaRatio::Pwl(vec![(0.0, 1.0), (0.1, 2.0), (0.2, 4.0)]));
        r[0].antenna.push(a);
    });
    let (rows, _) = run(&t, &wire, &gate_pin(0.1, 0.3));
    near(on(&rows, M1).par.limit, 6.0);
    let (rows, _) = run(&t, &wire, &gate_pin(0.1, 0.15));
    near(on(&rows, M1).par.limit, 3.0);
    // Below the first point the line of the last segment, as the reference checker does.
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.diff_area_ratio = Some(AntennaRatio::Pwl(vec![(0.02, 3.0), (0.1, 7.0), (0.2, 8.0)]));
        r[0].antenna.push(a);
    });
    let (rows, _) = run(&t, &wire, &gate_pin(0.1, 0.01));
    near(on(&rows, M1).par.limit, 6.1);
}

#[test]
fn the_side_area_is_the_perimeter_of_the_union_times_the_thickness() {
    let (t, d) = tech(|r| {
        let mut a = rule(1);
        a.side_area_ratio = Some(10.0);
        r[0].antenna.push(a);
        thick(r, 0, 0.4);
    });
    assert_eq!(d.len(), 0);
    // Two overlapping wires: a 1500 by 300 union, perimeter 3600 DBU = 3.6 um, 1.44 um2.
    let wires = [(M1, rect(0, 0, 1000, 300)), (M1, rect(500, 0, 1500, 300))];
    let (rows, _) = run(&t, &wires, &gate_pin(0.1, 0.0));
    let r = on(&rows, M1);
    near(r.psr.unwrap().actual, 14.4);
    near(r.psr.unwrap().limit, 10.0);
    assert_eq!(violations_of(&r, false)[0].0.code().as_str(), "DRC0202");
}

#[test]
fn overlapping_shapes_count_their_area_once() {
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.area_ratio = Some(100.0);
        r[0].antenna.push(a);
    });
    let wires = [
        (M1, rect(0, 0, 1000, 300)),
        (M1, rect(500, 0, 1500, 300)),
        (M1, rect(500, 0, 1000, 300)),
    ];
    let (rows, _) = run(&t, &wires, &gate_pin(0.1, 0.0));
    near(on(&rows, M1).par.actual, 4.5);
}

fn stack_rules(plus_cut: bool) -> impl FnOnce(&mut [LayerRules]) {
    move |r| {
        let mut m1 = rule(1);
        m1.area_ratio = Some(4.0);
        r[0].antenna.push(m1);
        let mut m2 = rule(1);
        m2.area_ratio = Some(4.0);
        m2.cum_area_ratio = Some(6.2);
        m2.cum_routing_plus_cut = plus_cut;
        r[2].antenna.push(m2);
        let mut v1 = rule(1);
        v1.area_ratio = Some(100.0);
        v1.cum_area_ratio = Some(3.3);
        v1.cum_routing_plus_cut = plus_cut;
        r[1].antenna.push(v1);
    }
}

fn two_metals() -> [(u16, Rect); 3] {
    [
        small_m1(),
        (V1, rect(100, 100, 300, 300)),
        (M2, rect(0, 0, 300, 1000)),
    ]
}

#[test]
fn only_the_cumulative_ratio_fails_when_each_layer_is_within_its_partial_limit() {
    let (t, _) = tech(stack_rules(false));
    let (rows, _) = run(&t, &two_metals(), &gate_pin(0.1, 0.0));
    let r = on(&rows, M2);
    near(r.par.actual, 3.0);
    assert!(!r.par.violated());
    near(r.car.actual, 6.0);
    near(r.car.limit, 6.2);
    // The limit 6.2 holds without the cut; lower it to see the failure.
    let (t, _) = tech(|r| {
        stack_rules(false)(r);
        r[2].antenna[0].cum_area_ratio = Some(5.5);
    });
    let (rows, _) = run(&t, &two_metals(), &gate_pin(0.1, 0.0));
    let r = on(&rows, M2);
    let v = violations_of(&r, false);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].0, Kind::CumulativeArea);
    assert_eq!(v[0].0.code().as_str(), "DRC0203");
    near(r.car.actual, 6.0);
}

#[test]
fn cumroutingpluscut_adds_the_cuts_to_the_cumulative_ratio() {
    let (t, _) = tech(stack_rules(true));
    let (rows, _) = run(&t, &two_metals(), &gate_pin(0.1, 0.0));
    let r = on(&rows, M2);
    // 3 (m1) + 0.4 (cut, 0.04 over 0.1) + 3 (m2).
    near(r.car.actual, 6.4);
    assert!(r.car.violated());
    // The cut layer continues from the metal below: 3 + 0.4 against 3.3.
    let c = on(&rows, V1);
    near(c.car.actual, 3.4);
    assert_eq!(violations_of(&c, true)[0].0.code().as_str(), "DRC0206");
    let (t, _) = tech(stack_rules(false));
    let (rows, _) = run(&t, &two_metals(), &gate_pin(0.1, 0.0));
    near(on(&rows, M2).car.actual, 6.0);
    // The cut layer counts its own cuts only.
    let c = on(&rows, V1);
    near(c.car.actual, 0.4);
    assert!(!c.car.violated());
}

#[test]
fn metal_joined_only_by_a_higher_layer_is_not_in_the_lower_partial_net() {
    let (t, _) = tech(|r| {
        let mut m1 = rule(1);
        m1.area_ratio = Some(100.0);
        r[0].antenna.push(m1);
        let mut v1 = rule(1);
        v1.area_ratio = Some(0.3);
        r[1].antenna.push(v1);
        let mut m2 = rule(1);
        m2.area_ratio = Some(100.0);
        r[2].antenna.push(m2);
    });
    let wires = [
        small_m1(),
        // A second piece of m1, 1.0 square micron, with no gate.
        (M1, rect(5000, 0, 6000, 1000)),
        (V1, rect(800, 100, 1000, 300)),
        (V1, rect(5000, 100, 5200, 300)),
        (M2, rect(800, 100, 5200, 300)),
    ];
    let (rows, _) = run(&t, &wires, &gate_pin(0.1, 0.0));
    near(on(&rows, M1).par.actual, 3.0);
    // Only the cut over the gate's metal is in the partial net at v1: 0.04 over 0.1.
    let c = on(&rows, V1);
    near(c.par.actual, 0.4);
    assert!(c.par.violated());
    assert_eq!(violations_of(&c, true)[0].0.code().as_str(), "DRC0205");
    // At m2 the bridge joins both and only its own area counts: 0.88 over 0.1.
    near(on(&rows, M2).par.actual, 8.8);
}

#[test]
fn two_pieces_that_reach_one_gate_through_lower_layers_add_up() {
    let (t, _) = tech(|r| {
        let mut m2 = rule(1);
        m2.area_ratio = Some(100.0);
        r[2].antenna.push(m2);
    });
    let wires = [
        (M1, rect(0, 0, 1000, 100)),
        (V1, rect(0, 0, 100, 100)),
        (V1, rect(900, 0, 1000, 100)),
        (M2, rect(0, 0, 100, 500)),
        (M2, rect(900, 0, 1000, 500)),
    ];
    let (rows, _) = run(&t, &wires, &gate_pin(0.1, 0.0));
    // 0.05 + 0.05 over 0.1, one row for the gate.
    near(on(&rows, M2).par.actual, 1.0);
}

#[test]
fn each_oxide_model_has_its_own_gate_area_and_limit() {
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.area_ratio = Some(4.0);
        r[0].antenna.push(a);
        let mut b = rule(2);
        b.area_ratio = Some(5.0);
        r[0].antenna.push(b);
    });
    let mut pin = gate_pin(0.1, 0.0);
    let mut m2 = PinAntennaModel::new(2);
    m2.gate_area.push(LayerArea {
        layer: Some(LayerId::new(0)),
        area_um2: 0.05,
    });
    pin.models.push(m2);
    let (rows, _) = run(&t, &[small_m1()], &pin);
    assert_eq!(rows.len(), 2);
    let (a, b) = (rows[0], rows[1]);
    assert_eq!((a.oxide, b.oxide), (1, 2));
    near(a.par.actual, 3.0);
    assert!(!a.violated());
    near(b.par.actual, 6.0);
    near(b.par.limit, 5.0);
    assert!(b.violated());
    assert_eq!(t.models, vec![1, 2]);
}

#[test]
fn a_gate_area_on_a_layer_applies_from_that_layer_up() {
    let (t, _) = tech(|r| {
        let mut m2 = rule(1);
        m2.area_ratio = Some(100.0);
        r[2].antenna.push(m2);
    });
    let mut pin = PinAntenna::default();
    let mut m = PinAntennaModel::new(1);
    m.gate_area.push(LayerArea {
        layer: Some(LayerId::new(2)),
        area_um2: 0.1,
    });
    pin.models.push(m);
    // On m1 the pin is no gate; on m2 it is.
    let wires = [
        small_m1(),
        (V1, rect(100, 100, 300, 300)),
        (M2, rect(0, 0, 300, 1000)),
    ];
    let (rows, _) = run(&t, &wires, &pin);
    near(on(&rows, M2).par.actual, 3.0);
}

#[test]
fn a_diffusion_reduction_and_the_minus_and_plus_modifiers() {
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.diff_area_ratio = Some(AntennaRatio::Value(100.0));
        a.area_minus_diff = Some(2.0);
        a.gate_plus_diff = Some(3.0);
        a.area_diff_reduce_pwl = Some(vec![(0.0, 1.0), (0.1, 0.5)]);
        r[0].antenna.push(a);
    });
    let (rows, _) = run(&t, &[(M1, rect(0, 0, 1000, 500))], &gate_pin(0.1, 0.05));
    // (0.5 * 0.75 - 2 * 0.05) / (0.1 + 3 * 0.05) = 0.275 / 0.25.
    near(on(&rows, M1).par.actual, 1.1);
}

#[test]
fn an_input_pin_without_gate_area_is_counted_and_no_gate() {
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.area_ratio = Some(4.0);
        r[0].antenna.push(a);
    });
    let (rows, stats) = run(&t, &[small_m1()], &PinAntenna::default());
    assert_eq!(rows.len(), 0);
    assert!(!stats.has_gate);
    assert_eq!(stats.inputs_without_gate, 1);
    assert_eq!(stats.first_without_gate, Some((7, 3)));
}

#[test]
fn a_side_rule_without_thickness_warns_and_skips_the_side_ratios() {
    let (t, d) = tech(|r| {
        let mut a = rule(1);
        a.side_area_ratio = Some(10.0);
        a.area_ratio = Some(100.0);
        r[0].antenna.push(a);
    });
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code().as_str(), "DRC0211");
    assert!(d[0].message.contains("m1"));
    let (rows, _) = run(&t, &[small_m1()], &gate_pin(0.1, 0.0));
    let r = on(&rows, M1);
    assert!(r.psr.is_none() && r.csr.is_none());
    near(r.par.actual, 3.0);
}

#[test]
fn a_library_without_antenna_rules_is_a_note() {
    struct One;
    impl Nets for One {
        fn count(&self) -> usize {
            0
        }
        fn cost(&self, _: usize) -> u32 {
            0
        }
        fn load<'a>(
            &'a self,
            _: usize,
            _: &mut Vec<PinRef<'a>>,
            _: &mut Vec<(u16, Rect)>,
            _: &mut Dropped,
        ) -> &'a [(u16, Rect)] {
            &[]
        }
        fn has_io_pin(&self, _: usize) -> bool {
            false
        }
        fn net_name(&self, _: usize) -> String {
            String::new()
        }
        fn pin_name(&self, _: u32, _: u16) -> String {
            String::new()
        }
        fn left_name(&self, _: Left, _: u32, _: u32) -> String {
            String::new()
        }
    }
    let (t, _) = tech(|_| {});
    let out = check_nets(&One, &t, 3, true, &craft_kernel::Job::default()).unwrap();
    assert_eq!(out.notes.len(), 1);
    assert_eq!(
        out.notes[0].code().as_str(),
        codes::ANTENNA_NO_RULES.as_str()
    );
}

/// Many nets of varied shape and size.
struct Many {
    wires: Vec<Vec<(u16, Rect)>>,
    antenna: PinAntenna,
}

impl Nets for Many {
    fn count(&self) -> usize {
        self.wires.len()
    }
    fn cost(&self, n: usize) -> u32 {
        self.wires[n].len() as u32 + 8
    }
    fn load<'a>(
        &'a self,
        n: usize,
        pins: &mut Vec<PinRef<'a>>,
        shapes: &mut Vec<(u16, Rect)>,
        left: &mut Dropped,
    ) -> &'a [(u16, Rect)] {
        if n % 100 == 1 {
            left.add(Left::Unplaced, n as u32, 9);
        }
        shapes.push(pin_shape());
        pins.push(PinRef {
            inst: n as u32,
            pin: 0,
            antenna: &self.antenna,
            input: true,
            shapes: (0, 1),
        });
        &self.wires[n]
    }
    fn has_io_pin(&self, n: usize) -> bool {
        n.is_multiple_of(7)
    }
    fn net_name(&self, n: usize) -> String {
        format!("n{n}")
    }
    fn pin_name(&self, inst: u32, _: u16) -> String {
        format!("i{inst}")
    }
    fn left_name(&self, why: Left, inst: u32, key: u32) -> String {
        format!("{why:?}/{inst}/{key}")
    }
}

#[test]
fn the_check_is_the_same_at_any_thread_count() {
    let (t, _) = tech(|r| {
        let mut m1 = rule(1);
        m1.area_ratio = Some(4.0);
        m1.diff_area_ratio = Some(AntennaRatio::Pwl(vec![(0.0, 2.0), (0.5, 9.0)]));
        r[0].antenna.push(m1);
        let mut m2 = rule(1);
        m2.area_ratio = Some(4.0);
        m2.cum_area_ratio = Some(8.0);
        r[2].antenna.push(m2);
    });
    let mut wires = Vec::new();
    for n in 0..3000i32 {
        let w = 200 + (n * 37) % 1500;
        let h = 100 + (n * 11) % 400;
        let mut v = vec![(M1, rect(0, 0, w, h))];
        if n % 3 == 0 {
            v.push((V1, rect(0, 0, 100, 100)));
            v.push((M2, rect(0, 0, 100 + (n % 500), 900)));
        }
        // A long net: a comb of shapes, many more than the brute-force limit.
        if n % 500 == 0 {
            for k in 0..200 {
                v.push((M1, rect(k * 100, 0, k * 100 + 100, 50)));
            }
        }
        wires.push(v);
    }
    let many = Many {
        wires,
        antenna: gate_pin(0.1, 0.0),
    };
    let job = craft_kernel::Job::default();
    let one = craft_kernel::run_at(1, || check_nets(&many, &t, 3, true, &job).unwrap()).unwrap();
    let eight = craft_kernel::run_at(8, || check_nets(&many, &t, 3, true, &job).unwrap()).unwrap();
    assert_ne!(one.rows.len(), 0);
    assert!(one.counts.iter().flatten().sum::<u64>() > 0);
    assert_eq!(one.rows, eight.rows);
    assert_eq!(one.counts, eight.counts);
    assert_eq!(one.worst, eight.worst);
    assert_eq!(one.nets_checked, 3000);
    assert_eq!(eight.nets_checked, 3000);
    assert_eq!(one.nets_without_gates, eight.nets_without_gates);
    let left: Vec<_> = one
        .notes
        .iter()
        .filter(|n| n.code().as_str() == "DRC0215")
        .collect();
    assert_eq!(left.len(), 1);
    assert!(
        left[0].message.starts_with("30 pins") && left[0].message.contains("Unplaced/1/9"),
        "{}",
        left[0].message
    );
    let texts = |c: &sc_drc::antenna::Checked| {
        c.notes
            .iter()
            .map(|n| (n.code().as_str().to_owned(), n.message.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(texts(&one), texts(&eight));
    let io: Vec<_> = one
        .notes
        .iter()
        .filter(|n| n.code().as_str() == "DRC0212")
        .collect();
    assert_eq!(io.len(), 1);
    assert!(
        io[0].message.contains("429 routed nets"),
        "{}",
        io[0].message
    );
    assert!(io[0].message.contains("n0"));
    // The sorted rows: net order.
    assert!(one.rows.windows(2).all(|w| w[0].net <= w[1].net));
}

#[test]
fn the_union_measure_counts_holes_and_shared_edges_once() {
    use sc_drc::antenna::union::{measure, pairs_between, pairs_within};
    // A ring of four rectangles around a 100 by 100 hole.
    let ring = [
        rect(0, 0, 300, 100),
        rect(0, 200, 300, 300),
        rect(0, 100, 100, 200),
        rect(200, 100, 300, 200),
    ];
    let (a, p) = measure(&ring);
    assert_eq!(a, 300 * 300 - 100 * 100);
    assert_eq!(p, 4 * 300 + 4 * 100);
    // Two abutting rectangles are one.
    assert_eq!(
        measure(&[rect(0, 0, 10, 10), rect(10, 0, 20, 10)]),
        (200, 60)
    );
    // Overlaps count once.
    assert_eq!(
        measure(&[rect(0, 0, 10, 10), rect(5, 5, 15, 15)]),
        (175, 60)
    );
    assert_eq!(measure(&[]), (0, 0));
    // The R-tree and the loop over all pairs find the same pairs.
    let chain: Vec<Rect> = (0..100).map(|k| rect(k * 10, 0, k * 10 + 10, 5)).collect();
    let mut found = Vec::new();
    pairs_within(&chain, |i, j| found.push((i, j)));
    found.sort_unstable();
    let want: Vec<(usize, usize)> = (0..99).map(|i| (i, i + 1)).collect();
    assert_eq!(found, want);
    let other: Vec<Rect> = (0..100)
        .map(|k| rect(k * 10 + 5, 5, k * 10 + 6, 9))
        .collect();
    let mut between = 0;
    pairs_between(&chain, &other, |_, _| between += 1);
    assert_eq!(between, 100);
}

#[test]
fn the_metal_of_a_block_pin_counts_with_its_partial_area() {
    // A block pin of 0.1 square microns on m1 with a partial metal area of 0.2 and a gate
    // area of 0.1: the metal area is 0.3 plus the wire outside the pin shape.
    let (t, _) = tech(|r| {
        let mut a = rule(1);
        a.area_ratio = Some(100.0);
        r[0].antenna.push(a);
    });
    let mut pin = gate_pin(0.1, 0.0);
    pin.partial_metal_area.push(LayerArea {
        layer: Some(LayerId::new(0)),
        area_um2: 0.2,
    });
    let shapes = [(M1, rect(0, 0, 1000, 100))];
    let pins = [PinRef {
        inst: 1,
        pin: 0,
        antenna: &pin,
        input: true,
        shapes: (0, 1),
    }];
    let wires = [(M1, rect(900, 0, 1500, 100))];
    let input = NetInput {
        net: 0,
        wires: &wires,
        pins: &pins,
        pin_shapes: &shapes,
    };
    let mut rows = Vec::new();
    sc_drc::antenna::net::check_net(&t, &input, &mut rows);
    // The union of pin and wire is 1500 by 100 = 0.15, plus 0.2 over 0.1.
    near(on(&rows, M1).par.actual, 3.5);
}

#[test]
fn the_union_perimeter_counts_spans_that_end_and_start_at_one_coordinate() {
    use sc_drc::antenna::union::measure;
    assert_eq!(measure(&[rect(0, 0, 10, 2), rect(10, 1, 20, 3)]), (40, 46));
    assert_eq!(measure(&[rect(0, 0, 2, 1), rect(2, 1, 4, 2)]), (4, 12));
    assert_eq!(
        measure(&[rect(7, 1, 8, 7), rect(9, 2, 10, 10), rect(0, 7, 1, 10)]),
        (6 + 8 + 3, 40)
    );
}

#[test]
#[allow(
    clippy::items_after_statements,
    clippy::cast_possible_wrap,
    reason = "a small oracle on a 16 by 16 grid"
)]
fn the_union_measure_equals_a_grid_oracle_on_random_rectangles() {
    use sc_drc::antenna::union::measure;
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |m: i32| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % u64::try_from(m).unwrap()) as i32
    };
    for _ in 0..2000 {
        let n = 1 + next(7) as usize;
        let rects: Vec<Rect> = (0..n)
            .map(|_| {
                let (x, y) = (next(10), next(10));
                rect(x, y, x + 1 + next(5), y + 1 + next(5))
            })
            .collect();
        const G: usize = 16;
        let mut cell = [[false; G]; G];
        for r in &rects {
            for x in r.lo.x..r.hi.x {
                for y in r.lo.y..r.hi.y {
                    cell[x as usize][y as usize] = true;
                }
            }
        }
        let at = |x: i64, y: i64| {
            (0..G as i64).contains(&x) && (0..G as i64).contains(&y) && cell[x as usize][y as usize]
        };
        let (mut area, mut perimeter) = (0i64, 0i64);
        for x in 0..G as i64 {
            for y in 0..G as i64 {
                if at(x, y) {
                    area += 1;
                    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        if !at(x + dx, y + dy) {
                            perimeter += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(measure(&rects), (area, perimeter), "{rects:?}");
    }
}
