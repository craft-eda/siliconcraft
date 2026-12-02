//! The decode of a select under assumptions: when a select that is not total on its own is
//! total at the points that satisfy what is known.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use sc_db::Db;
use sc_word::{SelectDecode, ValueId, WordIr, parse, select_decode, select_decode_under};

/// `a` is two bits; `%5`, `%6`, `%7`, `%14` are the hits of the values 0, 1, 2, 3.
/// `%10` is the select of a `case` over 0 with the else (the default is bit 1), `%16` the
/// select of the hits of 0, 1, 2 with no else.
const TEXT: &str = "sc.word 1
module \"top\" {
  %0 = input \"a\" : i2
  %1 = const 0x0 : i2
  %2 = const 0x1 : i2
  %3 = const 0x2 : i2
  %4 = const 0x3 : i2
  %5 = icmp eq %0, %1 : i1
  %6 = icmp eq %0, %2 : i1
  %7 = icmp eq %0, %3 : i1
  %8 = or %5, %6, %7 : i1
  %9 = not %8 : i1
  %10 = concat %9, %5 : i2
  %11 = not %6 : i1
  %12 = not %7 : i1
  %13 = and %11, %12 : i1
  %14 = icmp eq %0, %4 : i1
  %15 = not %14 : i1
  %16 = concat %7, %6, %5 : i3
  output \"s\" %10
  output \"t\" %16
  output \"u\" %13
  output \"v\" %15
}
";

fn ir() -> WordIr {
    let mut db = Db::new();
    let mut txn = db.begin();
    parse(TEXT, "t", &mut txn).unwrap().0
}

fn v(n: u32) -> ValueId {
    ValueId::new(n)
}

fn under(sel: u32, assumed: &[(u32, bool)]) -> SelectDecode {
    let a: Vec<(ValueId, bool)> = assumed.iter().map(|(n, t)| (v(*n), *t)).collect();
    select_decode_under(&ir(), v(sel), &a)
}

#[test]
fn without_assumptions_it_is_the_plain_decode() {
    let ir = ir();
    assert_eq!(
        select_decode(&ir, v(10)),
        SelectDecode {
            exclusive: true,
            total: false
        }
    );
    assert_eq!(
        select_decode_under(&ir, v(10), &[]),
        select_decode(&ir, v(10))
    );
    assert_eq!(
        select_decode(&ir, v(16)),
        SelectDecode {
            exclusive: true,
            total: false
        }
    );
}

#[test]
fn hits_assumed_false_make_the_else_total() {
    // The hits of 1 and 2 cannot occur, so a point that is not 0 is none: the else is the rest.
    let d = under(10, &[(6, false), (7, false)]);
    assert!(d.exclusive && d.total, "{d:?}");
    // Only one of them: the other still leaves a point that sets no bit... of the part that
    // would hold it.
    assert!(!under(10, &[(6, false)]).total);
    assert!(!under(10, &[(7, false)]).total);
}

#[test]
fn a_not_of_a_hit_assumed_true_is_the_hit_assumed_false() {
    assert!(under(10, &[(11, true), (12, true)]).total);
    // The same through an `and` that is assumed true as a whole.
    assert!(under(10, &[(13, true)]).total);
    // Assumed false: the opposite, no information about the hits being clear.
    assert!(!under(10, &[(13, false)]).total);
    // Not clear: the hit of 1 itself holds, and it is not a hit of 0.
    assert!(!under(10, &[(11, false)]).total);
}

#[test]
fn a_hit_assumed_true_confines_the_points() {
    // Every point that can occur is the hit of 0, which is bit 0 of the select.
    assert!(under(10, &[(5, true)]).total);
    // Confined to the hit of 1, the else is hit by the hit of 1 itself; it holds the bit.
    // The else tests the three hits, so the cube of the hit of 1 is not inside the part of 0.
    assert!(!under(10, &[(6, true)]).total);
}

#[test]
fn without_an_else_the_constants_assumed_away_complete_the_value() {
    assert!(!under(16, &[]).total);
    // The hit of 3 never occurs: 0, 1, 2 are held by the parts, and 3 cannot occur.
    let d = under(16, &[(14, false)]);
    assert!(d.exclusive && d.total, "{d:?}");
    // The same through a `not` of the hit assumed true.
    assert!(under(16, &[(15, true)]).total);
    // The wrong way round says nothing.
    assert!(!under(16, &[(14, true)]).total);
}

#[test]
fn an_assumption_that_is_no_decode_is_dropped() {
    // The input `a` is two bits wide, not one: no assumption.
    assert!(!under(10, &[(0, false)]).total);
    // A value that is no part of a decode: the `concat` itself is wider than a bit.
    assert!(!under(10, &[(16, false)]).total);
}

#[test]
fn a_select_that_is_no_decode_stays_none_under_assumptions() {
    let d = under(0, &[(6, false)]);
    assert_eq!(d, SelectDecode::default());
}
