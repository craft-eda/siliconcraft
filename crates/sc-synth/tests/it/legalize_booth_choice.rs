//! Why this file is Rust: the choice of `legalize_booth` under `mode = auto` reads the delays of
//! a library, and these libraries are built here with fixed delays (a line `p + 0 * h` on every
//! arc), so each estimate is known to the fs.
//!
//! The product: a signed 17 x 17 product plus one addend of 34 bits. The multiplier has 9
//! digits and 17 AND rows; with the constant row and the addend the heights are `h_and = 19`
//! (6 stages of the Dadda series) and `h_booth = 12` (5 stages). So `T_and = d(and2) + 6 d_fa`
//! and `T_booth = d(xor2) + d(select) + 5 d_fa`.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; a, b, c are the inputs, d the addend, y the sum"
)]

use craft_db::LibSet;
use craft_db::library::{ArcKind, FnVar, Function, Master, Nldm, PinDirection, Sense, TimingArc};
use craft_word::{Ext, MaccTerm, OpSpec, WordIr};
use sc_synth::{
    BoothCfg, BoothDelays, BoothMode, DontUse, LegalizeBooth, MatchLib,
    legalize_booth_with_evidence,
};

use super::common::word_oracle::B;
use super::delay::{comb, fit, libset, pin};

const INV: u64 = 0b01;
const NAND2: u64 = 0b0111;
const XOR2: u64 = 0b0110;
const AO22: u64 = 0xF888;
const FA_SUM: u64 = 0x96;
const FA_COUT: u64 = 0xE8;
const HA_SUM: u64 = 0b0110;
const HA_COUT: u64 = 0b1000;

/// A counter cell: inputs `A`, `B`, (`C`), outputs `Y` (the sum, every arc `sum_ps`) and `Z`
/// (the carry, every arc `carry_ps`); the pins sorted by name, as a library holds them.
fn counter(name: &str, k: u8, (sum, carry): (u64, u64), sum_ps: f64, carry_ps: f64) -> Master {
    let mut m = comb(
        name,
        10.0,
        k,
        sum,
        1.0,
        &vec![(sum_ps, 0.0); usize::from(k)],
    );
    let co = u16::try_from(m.pins.len()).unwrap();
    m.pins.push(pin(
        "Z",
        PinDirection::Output,
        0.0,
        Some(Function::TruthTable {
            vars: (0..u16::from(k)).map(FnVar::Pin).collect(),
            bits: carry,
        }),
    ));
    for i in 0..u16::from(k) {
        m.arcs.push(TimingArc {
            from: i,
            to: co,
            kind: ArcKind::Combinational,
            sense: Sense::Non,
            when: None,
            tables: std::sync::Arc::new(Nldm::default()),
            fit: Some(std::sync::Arc::new(craft_db::library::FittedDelay {
                rise: Some(fit(carry_ps, 0.0)),
                fall: Some(fit(carry_ps, 0.0)),
                rise_slew: None,
                fall_slew: None,
            })),
            sdf: None,
        });
    }
    m
}

/// A library with the inverter (10 ps), NAND2 (10 ps), XOR2 (20 ps), the full adder (`fa` ps
/// to the sum), the half adder (50 ps) and, when `select` is given, an AND-OR cell of that
/// delay.
fn library(fa: Option<f64>, select: Option<f64>) -> LibSet {
    let mut cells = vec![
        comb("INV", 1.0, 1, INV, 1.0, &[(10.0, 0.0)]),
        comb("NAND2", 2.0, 2, NAND2, 1.0, &[(10.0, 0.0); 2]),
        comb("XOR2", 4.0, 2, XOR2, 1.0, &[(20.0, 0.0); 2]),
        counter("HA", 2, (HA_SUM, HA_COUT), 50.0, 40.0),
    ];
    if let Some(fa) = fa {
        cells.push(counter("FA", 3, (FA_SUM, FA_COUT), fa, 80.0));
    }
    if let Some(s) = select {
        cells.push(comb("AO22", 3.0, 4, AO22, 1.0, &[(s, 0.0); 4]));
    }
    libset(cells)
}

/// The signed 17 x 17 product plus an addend, as one `macc` of 34 bits.
fn product() -> WordIr {
    let mut b = B::new();
    let a = b.input("a", 17);
    let c = b.input("b", 17);
    let d = b.input("c", 34);
    let terms = [
        MaccTerm {
            sub: false,
            a: d,
            b: None,
            ext: Ext::None,
            shift: 0,
        },
        MaccTerm {
            sub: false,
            a,
            b: Some(c),
            ext: Ext::Sext,
            shift: 0,
        },
    ];
    let y = b.op(OpSpec::Macc {
        terms: &terms,
        width: 34,
    });
    b.out("y", y);
    b.ir
}

/// The pass in `mode = auto` with the delays of `libs` and the margin `margin_pct`.
fn pass(libs: &LibSet, margin_pct: f64) -> LegalizeBooth {
    let ml = MatchLib::new(libs, &DontUse::none()).unwrap();
    LegalizeBooth::with(BoothCfg {
        margin_pct,
        ..BoothCfg::default()
    })
    .with_lib(&ml)
}

/// The estimates and the counts of the run on the product.
fn run(p: &LegalizeBooth) -> (u64, u64, u32, u32) {
    let (_, counts, ev) = legalize_booth_with_evidence(&product(), &p.cfg).unwrap();
    let (_, _, _, e, taken) = ev.estimates[0];
    assert_eq!((e.h_and, e.h_booth), (19, 12));
    assert_eq!(taken, counts.rewritten == 1);
    (e.t_and, e.t_booth, counts.rewritten, counts.rejected)
}

/// A slow full adder (100 ps) and a fast select (20 ps): the stage Booth saves is worth more
/// than the XOR and the select it adds. `T_and = 10 + 6 * 100`, `T_booth = 20 + 20 + 5 * 100`.
#[test]
fn a_slow_counter_takes_the_booth_rows() {
    let p = pass(&library(Some(100.0), Some(20.0)), 0.0);
    assert_eq!(p.unit_reason, None);
    assert_eq!(
        p.cfg.delays,
        BoothDelays {
            and2_fs: 10_000,
            xor2_fs: 20_000,
            select_fs: 20_000,
            counter_fs: 100_000,
            unit: false
        }
    );
    assert_eq!(run(&p), (610_000, 540_000, 1, 0));
}

/// A slow select (200 ps): `T_booth = 20 + 200 + 500 = 720` ps is above `T_and = 610` ps.
#[test]
fn a_slow_select_keeps_the_and_rows() {
    let p = pass(&library(Some(100.0), Some(200.0)), 0.0);
    assert_eq!(run(&p), (610_000, 720_000, 0, 1));
}

/// The boundary: with a select of 90 ps both estimates are 610 ps and Booth is taken; 1 fs more
/// and it is not. A margin of 1 % asks 6.1 ps more of Booth.
#[test]
fn equal_estimates_take_booth_and_the_margin_moves_the_boundary() {
    assert_eq!(
        run(&pass(&library(Some(100.0), Some(90.0)), 0.0)),
        (610_000, 610_000, 1, 0)
    );
    assert_eq!(
        run(&pass(&library(Some(100.0), Some(90.001)), 0.0)),
        (610_000, 610_001, 0, 1)
    );
    assert_eq!(
        run(&pass(&library(Some(100.0), Some(83.9)), 1.0)),
        (610_000, 603_900, 1, 0)
    );
    assert_eq!(
        run(&pass(&library(Some(100.0), Some(83.901)), 1.0)),
        (610_000, 603_901, 0, 1)
    );
}

/// No AND-OR cell: the select is two levels of the AND class, 20 ps.
#[test]
fn without_an_and_or_cell_the_select_is_two_levels() {
    let p = pass(&library(Some(100.0), None), 0.0);
    assert_eq!(p.cfg.delays.select_fs, 20_000);
    assert_eq!(run(&p), (610_000, 540_000, 1, 0));
}

/// No full adder cell: the sum of a counter is two XOR of the library (40 ps), in real time
/// and with no note; `always` and `never` ignore the estimate.
#[test]
fn without_a_full_adder_the_counter_is_two_xor_of_the_library() {
    let libs = library(None, Some(20.0));
    let p = pass(&libs, 0.0);
    assert!(!p.cfg.delays.unit);
    assert_eq!(p.cfg.delays.counter_fs, 2 * p.cfg.delays.xor2_fs);
    assert_eq!(p.unit_reason, None);
    // T_and = 10 + 6 * 40 = 250 ps, T_booth = 20 + 20 + 5 * 40 = 240 ps.
    assert_eq!(run(&p), (250_000, 240_000, 1, 0));
    for (mode, rewritten) in [(BoothMode::Always, 1), (BoothMode::Never, 0)] {
        let cfg = BoothCfg {
            mode,
            delays: library_delays_never_read(),
            ..BoothCfg::default()
        };
        let (_, counts, ev) = legalize_booth_with_evidence(&product(), &cfg).unwrap();
        assert_eq!(counts.rewritten, rewritten, "{mode:?}");
        assert!(ev.estimates.is_empty(), "{mode:?}");
    }
}

/// Delays that would reject every product: `always` must not read them.
fn library_delays_never_read() -> BoothDelays {
    BoothDelays {
        and2_fs: 0,
        xor2_fs: u64::MAX / 4,
        select_fs: u64::MAX / 4,
        counter_fs: 0,
        unit: false,
    }
}
