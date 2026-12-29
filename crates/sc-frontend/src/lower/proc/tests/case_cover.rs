//! A `case` whose items match every value of the selector leaves no path that keeps the old
//! value, also when wider items extend the selector (IEEE 1800-2023 12.5, 11.6.1).

use super::*;
use crate::exchange::model::ConvKind;

/// `case (s)` with no default over a 3-bit selector `s` that is extended to 32 bits, with one
/// item per entry of `items`; item `k` gives `y = k + 1`. `signed` is the sign of `s`, of the
/// extension and of the labels.
fn extended_case(signed: bool, items: &[&[&str]]) -> Exchange {
    let mut b = ExBuilder::new();
    let t3 = b.bits(3, signed, true);
    let t32 = b.bits(32, signed, true);
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let s = m.input("s", t3);
    let y = m.output("y", t4);
    let a = rd(&mut m, s);
    let sel = m.expr(Expr::Conv {
        kind: ConvKind::Resize,
        a,
        ty: t32,
        span: span(),
    });
    let mut built: Vec<(Vec<u32>, u32)> = Vec::new();
    for (k, labels) in items.iter().enumerate() {
        let ks: Vec<u32> = labels.iter().map(|h| m.konst(t32, h)).collect();
        let v = kw(&mut m, 4, &format!("{:x}", k + 1));
        built.push((ks, asg(&mut m, y, v)));
    }
    let refs: Vec<(&[u32], u32)> = built.iter().map(|(ks, b)| (ks.as_slice(), *b)).collect();
    let body = stmt_case(&mut m, CaseKind::Case, Check::None, sel, &refs, None);
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

/// Asserts that `ex` has no latch and that `y` is `want[s]` for each value `s`.
fn no_latch(ex: &Exchange, want: [u128; 8]) {
    let l = lowered(ex);
    assert_eq!(count(&l, OpKind::Latch), 0, "{}", text(&l));
    assert_eq!(of(&l.diags, &RTL0204).len(), 0);
    for (s, y) in (0u128..).zip(want) {
        assert_eq!(run(&l, &[("s", s)])["y"], y, "s={s}");
    }
}

/// Asserts that `ex` has one latch and its warning.
fn one_latch(ex: &Exchange) {
    let l = lowered(ex);
    assert_eq!(count(&l, OpKind::Latch), 1, "{}", text(&l));
    assert_eq!(of(&l.diags, &RTL0204).len(), 1);
}

#[test]
fn items_wider_than_the_selector_that_cover_its_values_leave_no_latch() {
    let full = extended_case(false, &[&["0", "1", "2"], &["3"], &["4", "5"], &["6", "7"]]);
    no_latch(&full, [1, 1, 1, 2, 3, 3, 4, 4]);
}

#[test]
fn a_value_of_an_extended_selector_without_an_item_is_a_latch() {
    // 5 has no item; the item 8 matches no value of a 3-bit selector.
    let gap = extended_case(false, &[&["0", "1", "2"], &["3"], &["4", "8"], &["6", "7"]]);
    one_latch(&gap);
}

#[test]
fn the_values_of_a_signed_selector_are_extended_by_its_sign() {
    // -4 to 3 is every value of a signed 3-bit selector; the items 4 to 7 match none of them.
    let neg = ["fffffffc", "fffffffd", "fffffffe", "ffffffff"];
    no_latch(
        &extended_case(true, &[&["0", "1", "2", "3"], &neg]),
        [1, 1, 1, 1, 2, 2, 2, 2],
    );
    one_latch(&extended_case(
        true,
        &[&["0", "1", "2", "3"], &["4", "5", "6", "7"]],
    ));
}
