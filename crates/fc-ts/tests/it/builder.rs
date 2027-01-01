//! Misuse of the builder is a diagnostic, never a panic.

use fc_ts::{Init, Lit, TsBuilder};

fn codes(b: TsBuilder) -> Vec<String> {
    b.build()
        .expect_err("the build must fail")
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

#[test]
fn a_literal_of_no_node() {
    let mut b = TsBuilder::new(1, 1);
    b.and(Lit::new(99, false), Lit::TRUE);
    assert_eq!(codes(b), ["FCT0001"]);
    let mut b = TsBuilder::new(1, 1);
    b.set_next(0, Lit::new(99, true));
    b.safety(Lit::new(50, false));
    b.assume(Lit::new(50, false));
    b.fairness(Lit::new(50, false));
    b.justice(&[Lit::new(50, false)]);
    assert_eq!(codes(b).len(), 5);
    let mut b = TsBuilder::new(1, 1);
    b.input(1);
    b.reg(7);
    b.set_next(3, Lit::TRUE);
    b.set_init(3, Init::One);
    assert_eq!(codes(b).len(), 4);
}

#[test]
fn an_initial_literal_over_an_input_or_a_literal_register() {
    let mut b = TsBuilder::new(1, 2);
    let x = b.input(0);
    b.set_init(0, Init::Lit(x));
    assert_eq!(codes(b), ["FCT0005"]);

    let mut b = TsBuilder::new(0, 2);
    let (r0, r1) = (b.reg(0), b.reg(1));
    b.set_init(0, Init::Lit(r1));
    b.set_init(1, Init::Lit(r0));
    assert_eq!(codes(b), ["FCT0005", "FCT0005"]);

    let mut b = TsBuilder::new(0, 1);
    b.set_init(0, Init::Lit(Lit::new(40, false)));
    assert_eq!(codes(b), ["FCT0005"]);
}

#[test]
fn an_initial_literal_over_plain_registers_is_fine() {
    let mut b = TsBuilder::new(0, 3);
    let (r0, r1) = (b.reg(0), b.reg(1));
    b.set_init(1, Init::Free);
    let a = b.and(r0, r1);
    b.set_init(2, Init::Lit(a));
    assert!(b.build().is_ok());
}

#[test]
fn counts_that_cannot_be_addressed() {
    let b = TsBuilder::new(u32::MAX, u32::MAX);
    assert_eq!(codes(b), ["FCT0007"]);
}

#[test]
fn diagnostics_are_capped() {
    let mut b = TsBuilder::new(0, 0);
    for _ in 0..1000 {
        b.safety(Lit::new(9, false));
    }
    assert_eq!(codes(b).len(), 16);
}
