//! Reset branches that hold an `if` (IEEE 1800-2023 9.4.2, page 232, 12.4, page 315).
//!
//! The reset branch runs like any other statement. A condition that is a constant folds, and
//! then the register resets to what the taken path assigns. A value that depends on a signal is
//! not a constant (`RTL0206`), and a variable that only some paths assign is `RTL0262`.

use super::*;

/// `if (!rst_n) <reset> else q <= d;` with the reset branch built by `reset`.
fn reset_with(reset: impl FnOnce(&mut ModBuilder<'_>, &Ff) -> u32) -> Exchange {
    async_ff(Edge::Neg, true, not_of, reset, q_next_d)
}

/// `q <= <hex>;` on four bits.
fn set_q(m: &mut ModBuilder<'_>, v: &Ff, hex: &str) -> u32 {
    let k = kw(m, 4, hex);
    nba(m, v.q, k)
}

fn only_reg(l: &Lowered) -> u32 {
    let regs = storage(l, OpKind::Reg);
    assert_eq!(regs.len(), 1, "{}", text(l));
    regs[0]
}

#[test]
fn if_on_a_constant_resets_to_the_taken_path() {
    // if (!rst_n) begin if (1'b1) q <= 5; else q <= 9; end else q <= d;
    let ex = reset_with(|m, v| {
        let c = kw(m, 1, "1");
        let (t, f) = (set_q(m, v, "5"), set_q(m, v, "9"));
        m.stmt_if(c, t, Some(f))
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"rst\" : i1\n  \
         %2 = input \"rst_n\" : i1\n  %3 = input \"en\" : i1\n  %4 = input \"d\" : i4\n  \
         %5 = input \"dw\" : i8\n  %6 = const 0x5 : i4\n  %7 = not %2 : i1\n  \
         %8 = reg \"q[3:0]\" %0, %4 rst async %7, %6 : i4\n  output \"q\" %8\n}\n"
    );
    // The other way round: the false arm is taken.
    let ex = reset_with(|m, v| {
        let c = kw(m, 1, "0");
        let (t, f) = (set_q(m, v, "5"), set_q(m, v, "9"));
        m.stmt_if(c, t, Some(f))
    });
    let l = lowered(&ex);
    assert_clean(&l);
    assert!(text(&l).contains("const 0x9 : i4"), "{}", text(&l));
    assert!(!text(&l).contains("0x5"), "{}", text(&l));
    let r = only_reg(&l);
    let (out, next) = run_state(&l, &[("rst_n", 0), ("d", 3)], &Storage::from([(r, 1)]));
    assert_eq!((out["q"], next[&r]), (9, 9));
}

#[test]
fn nested_constant_ifs_fold() {
    // if (1'b0) q <= 1; else if (1'b1) begin if (1'b0) q <= 2; else q <= 6; end
    let ex = reset_with(|m, v| {
        let (c0, c1, c2) = (kw(m, 1, "0"), kw(m, 1, "1"), kw(m, 1, "0"));
        let (a, b, c) = (set_q(m, v, "1"), set_q(m, v, "2"), set_q(m, v, "6"));
        let inner = m.stmt_if(c2, b, Some(c));
        let mid = m.stmt_if(c1, inner, None);
        m.stmt_if(c0, a, Some(mid))
    });
    let l = lowered(&ex);
    assert_clean(&l);
    assert!(text(&l).contains("const 0x6 : i4"), "{}", text(&l));
    assert!(text(&l).contains("rst async"), "{}", text(&l));
    let r = only_reg(&l);
    let (out, _) = run_state(&l, &[("rst_n", 0)], &Storage::from([(r, 3)]));
    assert_eq!(out["q"], 6);
}

#[test]
fn constant_false_if_leaves_a_register_that_holds() {
    // if (!rst_n) begin if (1'b0) q <= 5; end else q <= d;
    // The folded reset branch assigns nothing: q holds while the reset is active (10.4.2,
    // page 252) and has no asynchronous reset.
    let ex = reset_with(|m, v| {
        let c = kw(m, 1, "0");
        let t = set_q(m, v, "5");
        m.stmt_if(c, t, None)
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert!(!text(&l).contains("rst async"), "{}", text(&l));
    let r = only_reg(&l);
    let (_, next) = run_state(&l, &[("rst_n", 0), ("d", 3)], &Storage::from([(r, 7)]));
    assert_eq!(next[&r], 7, "holds while the reset is active");
    let (_, next) = run_state(&l, &[("rst_n", 1), ("d", 3)], &Storage::from([(r, 7)]));
    assert_eq!(next[&r], 3);
}

#[test]
fn if_on_a_signal_is_a_value_that_is_not_constant() {
    // if (!rst_n) begin if (en) q <= 1; else q <= 2; end else q <= d;
    let ex = reset_with(|m, v| {
        let en = rd(m, v.en);
        let (t, f) = (set_q(m, v, "1"), set_q(m, v, "2"));
        m.stmt_if(en, t, Some(f))
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0206);
    assert_eq!(
        d.message,
        "the reset branch assigns bits [3:0] of `q` a value that is not a constant"
    );
}

#[test]
fn if_on_a_signal_with_equal_constants_is_constant() {
    // if (en) q <= 5; else q <= 5;: two separate constants, the same value on every path.
    let ex = reset_with(|m, v| {
        let en = rd(m, v.en);
        let (t, f) = (set_q(m, v, "5"), set_q(m, v, "5"));
        m.stmt_if(en, t, Some(f))
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert!(text(&l).contains("rst async"), "{}", text(&l));
    let r = only_reg(&l);
    for en in [0u128, 1] {
        let (out, _) = run_state(&l, &[("rst_n", 0), ("en", en)], &Storage::from([(r, 1)]));
        assert_eq!(out["q"], 5, "en={en}");
    }
    // Different constants stay an error, whatever the order of the arms.
    let ex = reset_with(|m, v| {
        let en = rd(m, v.en);
        let (t, f) = (set_q(m, v, "5"), set_q(m, v, "4"));
        m.stmt_if(en, t, Some(f))
    });
    assert_eq!(one_error(&ex).code(), RTL0206);
}

#[test]
fn some_paths_on_a_signal_is_rtl0262() {
    // if (!rst_n) begin if (en) q <= 0; end else q <= d;
    let ex = reset_with(|m, v| {
        let en = rd(m, v.en);
        let t = set_q(m, v, "0");
        m.stmt_if(en, t, None)
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0262);
    assert_eq!(
        d.message,
        "the reset branch assigns bits [3:0] of `q` on some paths only; a register with an asynchronous reset needs one constant on every path"
    );
    // The else arm alone is the same.
    let ex = reset_with(|m, v| {
        let en = rd(m, v.en);
        let f = set_q(m, v, "0");
        let nothing = m.stmt_block(&[]);
        m.stmt_if(en, nothing, Some(f))
    });
    assert_eq!(one_error(&ex).code(), RTL0262);
}

#[test]
fn partial_variable_next_to_a_constant_one_is_rtl0262() {
    // The first variable resets to a constant; the second is assigned on some paths only.
    let ex = ff_module_with(&[("p", 4)], |m, v| {
        let rst = not_of(m, v.rst_n);
        let a = set_q(m, v, "3");
        let z = kw(m, 4, "0");
        let p = nba(m, v.extra[0], z);
        let en = rd(m, v.en);
        let part = m.stmt_if(en, p, None);
        let reset = m.stmt_block(&[a, part]);
        let n = q_next_d(m, v);
        let body = m.stmt_if(rst, reset, Some(n));
        let (ck, rn) = (rd(m, v.clk), rd(m, v.rst_n));
        m.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, ck), (Edge::Neg, rn)],
            body,
        );
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0262);
    assert!(d.message.contains("of `p`"), "{}", d.message);
}

#[test]
fn sync_reset_with_an_if_on_a_signal_is_logic() {
    // always_ff @(posedge clk) if (rst) begin if (en) q <= 1; else q <= 2; end else q <= d;
    // A synchronous reset is no separate branch: the value may depend on a signal.
    let ex = ff_module(|m, v| {
        let c = rd(m, v.rst);
        let en = rd(m, v.en);
        let (t, f) = (set_q(m, v, "1"), set_q(m, v, "2"));
        let r = m.stmt_if(en, t, Some(f));
        let n = q_next_d(m, v);
        let body = m.stmt_if(c, r, Some(n));
        let ck = rd(m, v.clk);
        m.proc_ff(Edge::Pos, ck, body);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert!(!text(&l).contains("rst async"), "{}", text(&l));
    let r = only_reg(&l);
    for (rst, en, d, want) in [(1, 1, 9, 1), (1, 0, 9, 2), (0, 1, 9, 9), (0, 0, 4, 4)] {
        let ins = [("rst", rst), ("en", en), ("d", d)];
        let (_, next) = run_state(&l, &ins, &Storage::from([(r, 7)]));
        assert_eq!(next[&r], want, "rst={rst} en={en} d={d}");
    }
}

// ----- a reset value that a variable holds -----

/// `always_ff @(posedge clk or negedge rst_n) if (!rst_n) q <= <read of src>; else q <= d;`
/// where `prep` declares the variables and the drivers and returns the variable `src`.
fn reset_from(prep: impl FnOnce(&mut ModBuilder<'_>, &Ff) -> u32) -> Exchange {
    ff_module(|m, v| {
        let src = prep(m, v);
        let value = rd(m, src);
        reset_to(m, v, value);
    })
}

/// The procedure with the reset branch `q <= value`.
fn reset_to(m: &mut ModBuilder<'_>, v: &Ff, value: u32) {
    let c = not_of(m, v.rst_n);
    let r = nba(m, v.q, value);
    let n = q_next_d(m, v);
    let body = m.stmt_if(c, r, Some(n));
    let (ck, rn) = (rd(m, v.clk), rd(m, v.rst_n));
    m.proc_events(
        ProcKind::AlwaysFf,
        &[(Edge::Pos, ck), (Edge::Neg, rn)],
        body,
    );
}

/// The register resets to `want` on four bits, with the constant in its reset.
fn assert_resets_to(ex: &Exchange, want: u128) {
    let l = lowered(ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert!(text(&l).contains("rst async"), "{}", text(&l));
    assert!(
        text(&l).contains(&format!("const {want:#x} : i4")),
        "{}",
        text(&l)
    );
    let r = only_reg(&l);
    let (out, _) = run_state(&l, &[("rst_n", 0), ("d", 1)], &Storage::from([(r, 1)]));
    assert_eq!(out["q"], want);
}

fn t4(m: &mut ModBuilder<'_>) -> u32 {
    m.bits(4, false, false)
}

/// `assign dst = src;` for each pair, `None` being the constant `4'h9`.
fn chain(m: &mut ModBuilder<'_>, links: &[(u32, Option<u32>)]) {
    for &(dst, src) in links {
        let l = rd(m, dst);
        let rhs = match src {
            Some(s) => rd(m, s),
            None => kw(m, 4, "9"),
        };
        m.assign(l, rhs);
    }
}

#[test]
fn async_reset_value_of_a_variable_driven_by_a_constant() {
    // logic [3:0] r; assign r = 4'h5; ... if (!rst_n) q <= r;
    let ex = reset_from(|m, _| {
        let ty = t4(m);
        let r = m.var("r", VarKind::Variable, ty);
        let (l, k) = (rd(m, r), kw(m, 4, "5"));
        m.assign(l, k);
        r
    });
    assert_resets_to(&ex, 5);
}

#[test]
fn async_reset_value_through_a_chain_of_assignments() {
    // assign a = 4'h9; assign b = a; assign r = b; and the assignments in reverse order.
    for reversed in [false, true] {
        let ex = reset_from(|m, _| {
            let ty = t4(m);
            let a = m.var("a", VarKind::Variable, ty);
            let b = m.var("b", VarKind::Variable, ty);
            let r = m.var("r", VarKind::Variable, ty);
            let mut links = [(a, None), (b, Some(a)), (r, Some(b))];
            if reversed {
                links.reverse();
            }
            chain(m, &links);
            r
        });
        assert_resets_to(&ex, 9);
    }
}

#[test]
fn async_reset_value_of_a_field_of_a_variable() {
    // logic [7:0] s; assign s[3:0] = 4'h3; assign s[7:4] = 4'hC; ... q <= s[7:4];
    let ex = ff_module(|m, v| {
        let ty = m.bits(8, false, false);
        let s = m.var("s", VarKind::Variable, ty);
        for (lo, hex) in [(0, "3"), (4, "c")] {
            let (l, k) = (field(m, s, lo, 4), kw(m, 4, hex));
            m.assign(l, k);
        }
        let value = field(m, s, 4, 4);
        reset_to(m, v, value);
    });
    assert_resets_to(&ex, 0xc);
}

#[test]
fn sync_reset_value_of_a_variable_is_logic() {
    // always_ff @(posedge clk) if (rst) q <= r; else q <= d; with assign r = en ? 1 : 2;
    let ex = ff_module(|m, v| {
        let ty = t4(m);
        let r = m.var("r", VarKind::Variable, ty);
        let (l, c, a, b) = (rd(m, r), rd(m, v.en), kw(m, 4, "1"), kw(m, 4, "2"));
        let sel = m.cond(c, a, b);
        m.assign(l, sel);
        let (value, rst) = (rd(m, r), rd(m, v.rst));
        let t = nba(m, v.q, value);
        let n = q_next_d(m, v);
        let body = m.stmt_if(rst, t, Some(n));
        let ck = rd(m, v.clk);
        m.proc_ff(Edge::Pos, ck, body);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert!(!text(&l).contains("rst async"), "{}", text(&l));
    let r = only_reg(&l);
    for (en, want) in [(0, 2), (1, 1)] {
        let ins = [("rst", 1), ("en", en), ("d", 9)];
        let (_, next) = run_state(&l, &ins, &Storage::from([(r, 7)]));
        assert_eq!(next[&r], want, "en={en}");
    }
}

#[test]
fn async_reset_value_of_a_variable_that_is_not_constant_is_rtl0206() {
    const MSG: &str = "the reset branch assigns bits [3:0] of `q` a value that is not a constant";
    // assign r = d;
    let ex = reset_from(|m, v| {
        let ty = t4(m);
        let r = m.var("r", VarKind::Variable, ty);
        let (l, k) = (rd(m, r), rd(m, v.d));
        m.assign(l, k);
        r
    });
    let d = one_error(&ex);
    assert_eq!((d.code(), d.message.as_str()), (&RTL0206, MSG));
    // assign r = en ? 4'h1 : 4'h2; the constants differ.
    let ex = reset_from(|m, v| {
        let ty = t4(m);
        let r = m.var("r", VarKind::Variable, ty);
        let (l, c, a, b) = (rd(m, r), rd(m, v.en), kw(m, 4, "1"), kw(m, 4, "2"));
        let sel = m.cond(c, a, b);
        m.assign(l, sel);
        r
    });
    let d = one_error(&ex);
    assert_eq!((d.code(), d.message.as_str()), (&RTL0206, MSG));
    // assign a = b; assign b = a; a loop of assignments has no constant.
    let ex = reset_from(|m, _| {
        let ty = t4(m);
        let a = m.var("a", VarKind::Variable, ty);
        let b = m.var("b", VarKind::Variable, ty);
        chain(m, &[(a, Some(b)), (b, Some(a))]);
        a
    });
    let errs = errors(&ex);
    let d = of(&errs, &RTL0206);
    assert_eq!(d.len(), 1, "{errs:?}");
    assert_eq!(d[0].message, MSG);
}

#[test]
fn async_reset_value_of_a_variable_that_a_procedure_drives_is_rtl0206() {
    // always_comb r = 4'h5; the value is a constant, but a procedure drives r.
    let ex = reset_from(|m, _| {
        let ty = t4(m);
        let r = m.var("r", VarKind::Variable, ty);
        let (l, k) = (rd(m, r), kw(m, 4, "5"));
        let a = m.stmt_assign(l, k, false);
        m.proc_comb(a);
        r
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0206);
}
