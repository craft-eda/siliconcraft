//! Small systems with answers computed by hand.

use fc_ts::{Init, Ts, TsBuilder};

pub(crate) fn build(b: TsBuilder) -> Ts {
    b.build().expect("the test system builds")
}

/// Two-bit counter, no input, starts at 0. Bad when the count is 3: fails at depth 3.
pub(crate) fn counter() -> Ts {
    let mut b = TsBuilder::new(0, 2);
    let (r0, r1) = (b.reg(0), b.reg(1));
    let x = b.xor(r1, r0);
    b.set_next(0, !r0);
    b.set_next(1, x);
    let bad = b.and(r0, r1);
    b.safety(bad);
    build(b)
}

/// `r' = r | x`, bad is `r`, assumption `!(r & x)`. Fails at depth 1 with x = 1 in cycle 0.
pub(crate) fn latch_input() -> Ts {
    let mut b = TsBuilder::new(1, 1);
    let (x, r) = (b.input(0), b.reg(0));
    let n = b.or(r, x);
    b.set_next(0, n);
    let rx = b.and(r, x);
    b.assume(!rx);
    b.safety(r);
    build(b)
}

/// One free register `f`, bad is `f`. Fails at depth 0 with `f = 1`.
pub(crate) fn free_bad() -> Ts {
    let mut b = TsBuilder::new(0, 1);
    let f = b.reg(0);
    b.set_init(0, Init::Free);
    b.set_next(0, f);
    b.safety(f);
    build(b)
}

/// No register: bad is the input. Fails at depth 0.
pub(crate) fn no_regs() -> Ts {
    let mut b = TsBuilder::new(1, 0);
    let x = b.input(0);
    b.safety(x);
    build(b)
}

/// `a` is free and `b` starts as `a`. Bad when they differ, which no initial state does.
pub(crate) fn lit_init() -> Ts {
    let mut b = TsBuilder::new(0, 2);
    let (a, bb) = (b.reg(0), b.reg(1));
    b.set_init(0, Init::Free);
    b.set_init(1, Init::Lit(a));
    b.set_next(0, a);
    b.set_next(1, bb);
    let d = b.xor(a, bb);
    b.safety(d);
    build(b)
}

/// `t' = !t` from 0. One justice property `{t}`.
pub(crate) fn toggle() -> Ts {
    let mut b = TsBuilder::new(0, 1);
    let t = b.reg(0);
    b.set_next(0, !t);
    b.justice(&[t]);
    build(b)
}

/// `a' = a ^ x` from 0, justice `{a}`, fairness `!x`.
pub(crate) fn fair() -> Ts {
    let mut b = TsBuilder::new(1, 1);
    let (x, a) = (b.input(0), b.reg(0));
    let n = b.xor(a, x);
    b.set_next(0, n);
    b.justice(&[a]);
    b.fairness(!x);
    build(b)
}

pub(crate) fn trace(init: &[bool], inputs: &[&[bool]], loop_start: Option<usize>) -> fc_ts::Trace {
    fc_ts::Trace {
        init: init.to_vec(),
        inputs: inputs.iter().map(|r| r.to_vec()).collect(),
        loop_start,
    }
}

pub(crate) const F: bool = false;
pub(crate) const T: bool = true;
