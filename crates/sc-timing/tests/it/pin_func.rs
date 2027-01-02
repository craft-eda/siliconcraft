//! The packed truth table of an output pin agrees with `Function::eval` on every row, for every
//! cell of the sky130 library (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::id::LibCellId;
use craft_db::library::{FnVar, PinDirection};
use sc_timing::delay::PackedLib;

#[test]
fn every_packed_pin_function_is_the_eval_of_the_library_function() {
    let set = crate::common::sky130();
    let (packed, _) = PackedLib::build(set).unwrap();
    let mut packed_pins = 0;
    for i in 0..set.cell_count() {
        let id = LibCellId::new(i);
        let master = set.master(id);
        for (p, pin) in master.pins.iter().enumerate() {
            let got = packed.pin_func(id, u16::try_from(p).unwrap());
            let f = pin.function.as_ref().filter(|f| {
                pin.direction == PinDirection::Output
                    && pin.three_state.is_none()
                    && f.vars().len() <= 6
                    && f.vars().iter().all(|v| matches!(v, FnVar::Pin(_)))
            });
            let (Some(got), Some(f)) = (got, f) else {
                assert_eq!(got.is_some(), f.is_some(), "{} pin {p}", master.name);
                continue;
            };
            packed_pins += 1;
            for row in 0..(1u32 << got.n) {
                let want = f.eval(&|v| match v {
                    FnVar::Pin(q) => got.vars[..usize::from(got.n)]
                        .iter()
                        .position(|x| *x == q)
                        .is_some_and(|k| (row >> k) & 1 == 1),
                    FnVar::State(_) => false,
                });
                assert_eq!(got.at(row), want, "{} pin {p} row {row}", master.name);
            }
        }
    }
    assert!(packed_pins > 100, "{packed_pins}");
}
