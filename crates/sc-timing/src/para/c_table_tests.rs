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

fn table() -> &'static CTable {
    // The table of the kit is data of the crate; a test table lives as long as the process.
    Box::leak(Box::new(
        CTable::parse(
            r#"{"library":"kit","rows":[
                {"anchor_um":10,"c_ff_per_um":0.10},
                {"anchor_um":100,"c_ff_per_um":0.20},
                {"anchor_um":1000,"c_ff_per_um":0.30}]}"#,
        )
        .unwrap(),
    ))
}

fn ctx() -> WireCtx {
    WireCtx {
        unit: UnitRc {
            h: (0.001, SIGNAL_C),
            v: (0.002, SIGNAL_C),
        },
        clock_unit: Ok(UnitRc {
            h: (0.001, CLOCK_C),
            v: (0.001, CLOCK_C),
        }),
        dbu_per_um: 1000.0,
        knobs: SteinerKnobs::new(0, 0.3),
        c_table: Some(table()),
        c_note: None,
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
    let u = env.unit_at(true, 3000.0).unwrap();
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
    let u = c.env(lut).unit_at(false, 100.0).unwrap();
    assert_eq!((u.h.0, u.v.0), (0.001, 0.002));
    assert_eq!((u.h.1, u.v.1), (0.20, 0.20));
}
