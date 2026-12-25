//! The capacitance per um of signal wires by Steiner length: each net reads the rate of its
//! own length, a clock net never reads the table.
#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "hand values in numeric tests"
)]

use sc_core::geom::Point;
use sc_steiner::{Lut, SteinerKnobs};

use super::*;

const CLOCK_C: f64 = 0.5;
const SIGNAL_C: f64 = 0.9;

fn table() -> CTable {
    CTable::parse(
        r#"{"library":"kit","rows":[
            {"anchor_um":10,"c_ff_per_um":0.10},
            {"anchor_um":100,"c_ff_per_um":0.20},
            {"anchor_um":1000,"c_ff_per_um":0.30}]}"#,
    )
    .unwrap()
}

fn ctx() -> WireCtx {
    WireCtx {
        unit: UnitRc {
            h: (0.001, SIGNAL_C),
            v: (0.002, SIGNAL_C),
            sink: (0.0, 0.0),
        },
        clock_unit: Ok(UnitRc {
            h: (0.001, CLOCK_C),
            v: (0.001, CLOCK_C),
            sink: (0.0, 0.0),
        }),
        dbu_per_um: 1000.0,
        knobs: SteinerKnobs::new(0, 0.3),
        c_table: Some(std::sync::Arc::new(table())),
        r_table: None,
        detour: None,
        notes: Vec::new(),
        density: None,
    }
}

fn pin(x_um: i32, id: u32) -> HypoPin {
    HypoPin {
        at: Some(Point {
            x: x_um * 1000,
            y: 0,
        }),
        id,
        name: format!("p{id}"),
        cap: [0.0; 2],
    }
}

/// The wire capacitance in fF of a two-pin net of `len_um` um, on the clock unit or the signal
/// one (the pins have no capacitance).
fn wire_c(ctx: &WireCtx, clock: bool, len_um: i32) -> f64 {
    let lut = Lut::load().unwrap();
    let w = hypothetical_net_of(&ctx.env(lut), clock, "n", &pin(0, 0), &[pin(len_um, 1)])
        .unwrap()
        .0;
    w.pi[0].moments()[0]
}

fn rate(len_um: i32) -> f64 {
    table().rate(f64::from(len_um))
}

#[test]
fn a_net_takes_the_rate_of_its_own_steiner_length() {
    let c = ctx();
    for len in [10, 40, 100, 400, 2000] {
        let got = wire_c(&c, false, len);
        let want = rate(len) * f64::from(len);
        assert!((got - want).abs() < 1e-9, "{len} um: {got} against {want}");
    }
    // The rates really differ along the table.
    assert!(rate(40) < rate(400));
}

#[test]
fn a_net_split_by_a_buffer_gets_the_rate_of_each_part() {
    let c = ctx();
    let whole = wire_c(&c, false, 400);
    let (a, b) = (wire_c(&c, false, 100), wire_c(&c, false, 300));
    assert!((a - rate(100) * 100.0).abs() < 1e-9);
    assert!((b - rate(300) * 300.0).abs() < 1e-9);
    // The parts are charged less per um than the whole: the rate follows each net's length.
    assert!(a + b < whole - 1.0, "{} against {whole}", a + b);
}

#[test]
fn a_clock_net_never_reads_the_table() {
    let c = ctx();
    for len in [5, 100, 3000] {
        let got = wire_c(&c, true, len);
        assert!(
            (got - CLOCK_C * f64::from(len)).abs() < 1e-9,
            "{len}: {got}"
        );
    }
    // The strip bound of a clock net reads the clock unit as well.
    let lut = Lut::load().unwrap();
    let env = c.env(lut);
    let u = env.unit_at(true, 3000.0, 1, None).unwrap();
    assert_eq!((u.h.1, u.v.1), (CLOCK_C, CLOCK_C));
}

#[test]
fn without_a_table_every_net_has_the_flat_unit() {
    let mut c = ctx();
    c.c_table = None;
    for len in [10, 400] {
        assert!((wire_c(&c, false, len) - SIGNAL_C * f64::from(len)).abs() < 1e-9);
    }
}

#[test]
fn the_table_leaves_the_resistance_of_each_direction() {
    let c = ctx();
    let lut = Lut::load().unwrap();
    let u = c.env(lut).unit_at(false, 100.0, 1, None).unwrap();
    assert_eq!((u.h.0, u.v.0), (0.001, 0.002));
    assert_eq!((u.h.1, u.v.1), (0.20, 0.20));
}

/// The resistance table of `wire.signal_r_by_length`: 0.02 kOhm per um at 10 um, 0.01 at 1000.
fn r_table() -> CTable {
    let rows = ["10:0.02".to_owned(), "1000:0.01".to_owned()];
    CTable::by_length("wire.signal_r_by_length", &rows)
        .unwrap()
        .unwrap()
}

#[test]
fn a_resistance_table_sets_the_resistance_of_a_signal_net_by_its_length() {
    let c = WireCtx {
        r_table: Some(std::sync::Arc::new(r_table())),
        ..ctx()
    };
    let lut = Lut::load().unwrap();
    let env = c.env(lut);
    for len in [5.0, 100.0, 3000.0] {
        let u = env.unit_at(false, len, 1, None).unwrap();
        let want = r_table().rate(len);
        assert_eq!((u.h.0, u.v.0), (want, want), "{len}");
        // The capacitance still comes from its own table.
        assert_eq!(u.h.1, table().rate(len));
    }
    // The resistance falls with the length here, so the rates differ.
    assert!(r_table().rate(100.0) < r_table().rate(10.0));
    // A clock net reads neither table.
    let u = env.unit_at(true, 100.0, 1, None).unwrap();
    assert_eq!((u.h.0, u.v.1), (0.001, CLOCK_C));
}

#[test]
fn a_sink_stub_adds_its_capacitance_once_per_sink_and_never_on_a_clock_net() {
    let mut c = ctx();
    c.c_table = None;
    c.unit.sink = (0.05, 0.3);
    let lut = Lut::load().unwrap();
    let env = c.env(lut);
    let sinks: Vec<HypoPin> = (1..=5)
        .map(|i| pin(10 * i, u32::try_from(i).unwrap()))
        .collect();
    let load = |clock: bool| {
        hypothetical_net_of(&env, clock, "n", &pin(0, 0), &sinks)
            .unwrap()
            .0
            .pi[0]
            .moments()[0]
    };
    // A chain of 50 um: the wire plus 5 stubs of 0.3 fF.
    assert!(
        (load(false) - (SIGNAL_C * 50.0 + 5.0 * 0.3)).abs() < 1e-9,
        "{}",
        load(false)
    );
    assert!((load(true) - CLOCK_C * 50.0).abs() < 1e-9, "{}", load(true));
    // The stub resistance is on the path to each sink: the Elmore delay of the first sink grows
    // by at least the stub resistance times its own stub capacitance half.
    let mut no = ctx();
    no.c_table = None;
    let plain = hypothetical_net_of(&no.env(lut), false, "n", &pin(0, 0), &sinks)
        .unwrap()
        .0;
    let stub = hypothetical_net_of(&env, false, "n", &pin(0, 0), &sinks)
        .unwrap()
        .0;
    assert!(stub.elmore(Rf::Rise)[0] > plain.elmore(Rf::Rise)[0] + 0.05 * 0.15);
}

#[test]
fn the_strip_bound_counts_the_sink_stubs() {
    let mut c = ctx();
    c.c_table = None;
    let lut = Lut::load().unwrap();
    let spec = |n: u32| NetSpec {
        name: "n".to_owned(),
        pins: (0..=n)
            .map(|i| crate::wire::NetPin {
                at: Some(Point {
                    x: i32::try_from(i).unwrap() * 5000,
                    y: 0,
                }),
                id: i,
                name: format!("p{i}"),
                port: false,
            })
            .collect(),
        sink_caps: [vec![0.0; n as usize], vec![0.0; n as usize]],
        clock_unit: false,
        buffered_ok: false,
        drive: 0,
        stored: None,
    };
    let plain = bounded_wire(&c.env(lut), &spec(8)).unwrap().0;
    c.unit.sink = (0.05, 0.3);
    let stub = bounded_wire(&c.env(lut), &spec(8)).unwrap().0;
    let (p, s) = (plain.pi[0].moments()[0], stub.pi[0].moments()[0]);
    assert!((s - p - 8.0 * 0.3).abs() < 1e-9, "{s} {p}");
    assert!(stub.elmore(Rf::Rise)[0] > plain.elmore(Rf::Rise)[0]);
}

/// Detour factors: 0.9 at one sink, 1.2 from three sinks on.
fn detour() -> Detour {
    let rows = ["1:0.9".to_owned(), "3:1.2".to_owned()];
    Detour::by_sinks("wire.signal_detour_by_sinks", &rows)
        .unwrap()
        .unwrap()
}

/// A net carries the wire of its detoured length: the Steiner length times the factor of its
/// sink count, at the rate of the table at that product.
#[test]
fn a_net_carries_the_wire_of_its_detoured_length() {
    let mut c = ctx();
    c.detour = Some(std::sync::Arc::new(detour()));
    // One sink: 0.9 times the length, and the rate of the table at 0.9 times the length.
    for len in [20, 100, 400] {
        let detoured = 0.9 * f64::from(len);
        let want = table().rate(detoured) * detoured;
        let got = wire_c(&c, false, len);
        assert!((got - want).abs() < 1e-9, "{len} um: {got} against {want}");
    }
    // Three sinks on a line of 300 um: the Steiner length is 300 um, the factor 1.2.
    let lut = Lut::load().unwrap();
    let w = hypothetical_net_of(
        &c.env(lut),
        false,
        "n",
        &pin(0, 0),
        &[pin(100, 1), pin(200, 2), pin(300, 3)],
    )
    .unwrap()
    .0;
    let want = table().rate(360.0) * 360.0;
    assert!((w.pi[0].moments()[0] - want).abs() < 1e-9, "{want}");
    // Without factors the same net has the wire of its Steiner length.
    let flat = wire_c(&ctx(), false, 300);
    assert!((flat - rate(300) * 300.0).abs() < 1e-9);
    assert!(want > flat + 1.0);
}

#[test]
fn the_detour_scales_the_resistance_too_and_leaves_the_sink_stub() {
    let mut c = ctx();
    c.detour = Some(std::sync::Arc::new(detour()));
    c.c_table = None;
    c.unit.sink = (0.04, 0.03);
    let lut = Lut::load().unwrap();
    let env = c.env(lut);
    let u = env.unit_at(false, 50.0, 3, None).unwrap();
    assert_eq!(u.h, (0.001 * 1.2, SIGNAL_C * 1.2));
    assert_eq!(u.v, (0.002 * 1.2, SIGNAL_C * 1.2));
    assert_eq!(u.sink, (0.04, 0.03));
    // The plan of a repair and the estimate read one rule.
    assert_eq!(c.unit_at(&c.unit, false, 50.0, 3, None), u);
}

#[test]
fn a_clock_net_never_takes_the_detour_factor() {
    let mut c = ctx();
    c.detour = Some(std::sync::Arc::new(detour()));
    for len in [5, 100, 3000] {
        let got = wire_c(&c, true, len);
        assert!(
            (got - CLOCK_C * f64::from(len)).abs() < 1e-9,
            "{len}: {got}"
        );
    }
    let lut = Lut::load().unwrap();
    assert_eq!(
        c.env(lut).unit_at(true, 100.0, 40, None).unwrap(),
        c.clock_unit.clone().unwrap()
    );
}

/// A signal net of `n` sinks on a line, 1 um apart.
fn wide(n: u32) -> NetSpec {
    NetSpec {
        name: "n".to_owned(),
        pins: (0..=n)
            .map(|i| NetPin {
                at: Some(Point {
                    x: i32::try_from(i).unwrap() * 1000,
                    y: 0,
                }),
                id: i,
                name: format!("p{i}"),
                port: false,
            })
            .collect(),
        sink_caps: [vec![0.0; n as usize], vec![0.0; n as usize]],
        clock_unit: false,
        buffered_ok: false,
        drive: 0,
        stored: None,
    }
}

/// The strip bound of a net of many sinks takes the factor of its sink count.
#[test]
fn the_strip_bound_takes_the_factor_of_its_sink_count() {
    let lut = Lut::load().unwrap();
    let mut c = ctx();
    c.c_table = None;
    let plain = bounded_wire(&c.env(lut), &wide(8)).unwrap().0;
    c.detour = Some(std::sync::Arc::new(detour()));
    let detoured = bounded_wire(&c.env(lut), &wide(8)).unwrap().0;
    let (a, b) = (plain.pi[0].moments()[0], detoured.pi[0].moments()[0]);
    assert!(a > 0.0 && (b - 1.2 * a).abs() < 1e-9 * a, "{a} {b}");
}

/// The tree the parasitics writer gets carries the factor of the sink count of its net.
#[test]
fn the_written_tree_takes_the_factor_of_its_sink_count() {
    let lut = Lut::load().unwrap();
    let mut c = ctx();
    c.c_table = None;
    c.detour = Some(std::sync::Arc::new(detour()));
    let cap = |n: u32| -> f64 {
        let pins = (0..=n).map(crate::types::VertexId).collect();
        let p = write::net_parasitics(&c.env(lut), 0, &wide(n), pins).unwrap();
        p.rc.edge_c.iter().sum()
    };
    // A line of 1 um per sink at 0.9 fF per um: the factor 0.9 at one sink, 1.2 at four.
    assert!((cap(1) - SIGNAL_C * 0.9).abs() < 1e-12, "{}", cap(1));
    assert!((cap(4) - 4.0 * SIGNAL_C * 1.2).abs() < 1e-12, "{}", cap(4));
}
