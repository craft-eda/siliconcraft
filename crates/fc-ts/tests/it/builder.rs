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

#[test]
fn a_name_for_an_item_that_does_not_exist() {
    use fc_ts::NameKind;
    let mut b = TsBuilder::new(1, 0);
    let x = b.input(0);
    b.safety(x);
    b.name(NameKind::Input, 7, "ghost");
    b.name(NameKind::Reg, 0, "none");
    b.name(NameKind::Safety, 1, "second");
    b.name(NameKind::Justice, 0, "none");
    b.name(NameKind::Input, 0, "x");
    assert_eq!(codes(b), ["FCT0011"; 4]);
}

#[test]
fn a_second_name_replaces_the_first_and_many_names_are_cheap() {
    use fc_ts::NameKind;
    let n = 200_000;
    let mut b = TsBuilder::new(n, 0);
    for i in (0..n).rev() {
        b.name(NameKind::Input, i, "first");
    }
    b.name(NameKind::Input, 5, "last");
    let ts = b.build().unwrap();
    assert_eq!(ts.names.get(NameKind::Input, 5), Some("last"));
    assert_eq!(ts.names.get(NameKind::Input, n - 1), Some("first"));
    assert_eq!(ts.names.iter().count(), n as usize);
}

#[test]
fn many_literal_initial_values_over_one_cone_build_in_one_pass() {
    // The check was quadratic: each register walked the whole cone. 100,000 registers over a
    // cone of 100,000 gates is 10^10 steps that way.
    let n = 100_000;
    let mut b = TsBuilder::new(0, n + 1);
    b.set_init(0, Init::Free);
    let mut a = b.reg(0);
    for _ in 0..n {
        a = b.and(a, Lit::TRUE);
    }
    for r in 1..=n {
        b.set_init(r, Init::Lit(a));
    }
    let ts = b.build().unwrap();
    assert!(!ts.init_is_cube());
}

#[test]
fn the_cube_and_the_justice_accessors() {
    let mut b = TsBuilder::new(0, 1);
    b.justice(&[]);
    b.justice(&[Lit::TRUE]);
    let ts = b.build().unwrap();
    assert!(ts.init_is_cube());
    assert_eq!(ts.justice(0), Some(&[][..]));
    assert_eq!(ts.justice(1), Some(&[Lit::TRUE][..]));
    assert_eq!(ts.justice(2), None);
}

#[test]
fn eval_refuses_slices_of_the_wrong_length() {
    let mut b = TsBuilder::new(2, 1);
    b.safety(Lit::TRUE);
    let ts = b.build().unwrap();
    let mut v = Vec::new();
    assert_eq!(ts.eval(&[false], &[false, false], &mut v), Ok(()));
    let e = ts.eval(&[], &[false, false], &mut v).unwrap_err();
    assert_eq!((e.what, e.expected, e.got), ("registers", 1, 0));
    let e = ts.eval(&[false], &[false], &mut v).unwrap_err();
    assert_eq!((e.what, e.expected, e.got), ("inputs", 2, 1));
    assert!(ts.forced_init(&[]).is_err());
}

#[test]
fn extending_keeps_the_logic_and_moves_the_ids() {
    use fc_ts::{NameKind, Target, Trace, replay};
    // r' = r | x, bad r: fails at depth 1.
    let mut b = TsBuilder::new(1, 1);
    let (x, r) = (b.input(0), b.reg(0));
    let n = b.or(r, x);
    b.set_next(0, n);
    b.safety(r);
    let rx = b.and(r, !x);
    b.assume(!rx);
    b.name(NameKind::Reg, 0, "r");
    let ts = b.build().unwrap();
    // One more input y and one more register m that remembers y; a second property on m.
    let (mut e, map) = TsBuilder::extending(&ts, 1, 1);
    let (y, m) = (e.input(1), e.reg(1));
    e.set_next(1, y);
    e.safety(m);
    let ext = e.build().unwrap();
    assert_eq!(ext.num_inputs(), 2);
    assert_eq!(ext.num_regs(), 2);
    assert_eq!(ext.safety().len(), 2);
    assert_eq!(ext.names.get(NameKind::Reg, 0), Some("r"));
    // The old property is the old literal in the new numbering.
    assert_eq!(ext.safety()[0], map.lit(ts.safety()[0]));
    assert_eq!(ext.assumptions()[0], map.lit(ts.assumptions()[0]));
    let t = Trace::full(
        vec![false, false],
        vec![vec![true, false], vec![true, false]],
        None,
    );
    assert_eq!(replay(&ext, Target::Safety(0), &t), Ok(()));
    assert_eq!(
        replay(&ext, Target::Safety(1), &t),
        Err(fc_ts::ReplayError::NotBad)
    );
    let t = Trace::full(
        vec![false, false],
        vec![vec![true, true], vec![true, false]],
        None,
    );
    assert_eq!(replay(&ext, Target::Safety(1), &t), Ok(()));
}
