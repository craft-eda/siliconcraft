//! Reset branches that hold an `if` (IEEE 1800-2023 9.4.2, page 232, 12.4, page 315).
//!
//! The reset branch runs like any other statement. A condition that is a constant folds, and
//! then the register resets to what the taken path assigns. A value that depends on a signal is
//! not a constant (`RTL0206`), and a variable that only some paths assign is `RTL0262`.

use super::*;
use crate::codes::RTL0203;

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
    let next = rd(m, v.d);
    reset_var(m, v, (v.q, value), next);
}

/// `always_ff @(posedge clk or negedge rst_n) if (!rst_n) target <= value; else target <= next;`
fn reset_var(m: &mut ModBuilder<'_>, v: &Ff, (target, value): (u32, u32), next: u32) {
    let c = not_of(m, v.rst_n);
    let r = nba(m, target, value);
    let n = nba(m, target, next);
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
    let errs = errors_within(ex);
    let d = of(&errs, &RTL0206);
    assert_eq!(d.len(), 1, "{errs:?}");
    assert_eq!(d[0].message, MSG);
}

/// The errors of a lowering that must fail, from a thread that is given 30 seconds: a fold
/// that does not end on a loop of assignments fails the test instead of hanging it.
fn errors_within(ex: Exchange) -> Vec<Diagnostic> {
    let (tx, rx) = std::sync::mpsc::channel();
    // One watchdog thread that only reports its own result, so no order of threads is involved.
    std::thread::Builder::new()
        .name("assign-loop".to_owned())
        .spawn(move || {
            let _ = tx.send(lower(&ex, &OPTS, None).err());
        })
        .expect("the thread starts");
    match rx.recv_timeout(std::time::Duration::from_secs(30)) {
        Ok(Some(d)) => d,
        Ok(None) => panic!("the lowering worked"),
        Err(e) => panic!("the lowering did not end: {e}"),
    }
}

/// `s` of 8 bits with `s[3:0] = 4'h3`, and the register `p` of 8 bits that resets to `s`.
fn reset_p_from_s(high: impl FnOnce(&mut ModBuilder<'_>, u32)) -> Exchange {
    ff_module_with(&[("p", 8)], |m, v| {
        let ty = m.bits(8, false, false);
        let s = m.var("s", VarKind::Variable, ty);
        let (l, k) = (field(m, s, 0, 4), kw(m, 4, "3"));
        m.assign(l, k);
        high(m, s);
        let (value, next) = (rd(m, s), rd(m, v.dw));
        reset_var(m, v, (v.extra[0], value), next);
    })
}

#[test]
fn async_reset_value_across_two_assigned_pieces_folds() {
    // assign s[3:0] = 4'h3; assign s[7:4] = 4'hc; p <= s;
    let ex = reset_p_from_s(|m, s| {
        let (l, k) = (field(m, s, 4, 4), kw(m, 4, "c"));
        m.assign(l, k);
    });
    let l = lowered(&ex);
    // The only note is the undriven output `q` of the shared module.
    assert_eq!(of(&l.diags, &RTL0203).len(), l.diags.len(), "{:?}", l.diags);
    assert_clean(&l);
    assert!(text(&l).contains("const 0xc3 : i8"), "{}", text(&l));
    let r = only_reg(&l);
    let (out, _) = run_state(&l, &[("rst_n", 0)], &Storage::from([(r, 1)]));
    assert_eq!(out["p"], 0xc3);
}

#[test]
fn async_reset_value_with_bits_from_a_procedure_is_rtl0206() {
    // assign s[3:0] = 4'h3; always_comb s[7:4] = 4'h5; p <= s;
    let ex = reset_p_from_s(|m, s| {
        let (l, k) = (field(m, s, 4, 4), kw(m, 4, "5"));
        let a = m.stmt_assign(l, k, false);
        m.proc_comb(a);
    });
    let d = one_error(&ex);
    assert_eq!(
        (d.code(), d.message.as_str()),
        (
            &RTL0206,
            "the reset branch assigns bits [7:0] of `p` a value that is not a constant"
        )
    );
}

#[test]
fn async_reset_value_from_an_instance_output_is_rtl0206() {
    // module c(output [3:0] y); assign y = 4'h5; ... c u0 (.y(r)); if (!rst_n) q <= r;
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let t1 = b.bits(1, false, false);
    let mut c = b.module("c");
    let y = c.output("y", t4);
    let (l, k) = (rd(&mut c, y), kw(&mut c, 4, "5"));
    c.assign(l, k);
    let mc = c.done();
    let mut m = b.module("t");
    let (clk, rst_n, d) = (m.input("clk", t1), m.input("rst_n", t1), m.input("d", t4));
    let q = m.output("q", t4);
    let r = m.var("r", VarKind::Variable, t4);
    let rr = rd(&mut m, r);
    m.inst("u0", mc, &[Some(rr)]);
    let (c0, value, next) = (not_of(&mut m, rst_n), rd(&mut m, r), rd(&mut m, d));
    let (t, f) = (nba(&mut m, q, value), nba(&mut m, q, next));
    let body = m.stmt_if(c0, t, Some(f));
    let (ck, rn) = (rd(&mut m, clk), rd(&mut m, rst_n));
    m.proc_events(
        ProcKind::AlwaysFf,
        &[(Edge::Pos, ck), (Edge::Neg, rn)],
        body,
    );
    m.done();
    let d = one_error(&b.finish(&[1]));
    assert_eq!(
        (d.code(), d.message.as_str()),
        (
            &RTL0206,
            "the reset branch assigns bits [3:0] of `q` a value that is not a constant"
        )
    );
}

#[test]
fn async_reset_value_from_a_tristate_driver_is_rtl0206() {
    // wire [3:0] r; assign r = en ? 4'h5 : 4'bz; if (!rst_n) q <= r;
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, true);
    let t1 = b.bits(1, false, true);
    let mut m = b.module("t");
    let (clk, rst_n, en) = (m.input("clk", t1), m.input("rst_n", t1), m.input("en", t1));
    let d = m.input("d", t4);
    let q = m.output("q", t4);
    let r = m.var("r", VarKind::Wire, t4);
    let (l, c, five, z) = (
        rd(&mut m, r),
        rd(&mut m, en),
        m.konst(t4, "5"),
        m.xconst(t4, "0", "0", "f"),
    );
    let drv = m.cond(c, five, z);
    m.assign(l, drv);
    let (c0, value, next) = (not_of(&mut m, rst_n), rd(&mut m, r), rd(&mut m, d));
    let (t, f) = (nba(&mut m, q, value), nba(&mut m, q, next));
    let body = m.stmt_if(c0, t, Some(f));
    let (ck, rn) = (rd(&mut m, clk), rd(&mut m, rst_n));
    m.proc_events(
        ProcKind::AlwaysFf,
        &[(Edge::Pos, ck), (Edge::Neg, rn)],
        body,
    );
    m.done();
    let d = one_error(&b.finish(&[0]));
    assert_eq!(
        (d.code(), d.message.as_str()),
        (
            &RTL0206,
            "the reset branch assigns bits [3:0] of `q` a value that is not a constant"
        )
    );
}

/// `n` registers `o_i`, each resetting to its byte of one constant table `tab` of `8 n` bits.
fn table_readers(n: u32) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t8) = (b.bits(1, false, false), b.bits(8, false, false));
    let tt = b.bits(8 * n, false, false);
    let mut m = b.module("t");
    let (clk, rst_n, d) = (m.input("clk", t1), m.input("rst_n", t1), m.input("d", t8));
    let outs: Vec<u32> = (0..n).map(|i| m.output(&format!("o{i}"), t8)).collect();
    let tab = m.var("tab", VarKind::Variable, tt);
    let items: Vec<u32> = (0..n)
        .map(|i| m.konst(t8, &format!("{:x}", i + 1)))
        .collect();
    let (l, table) = (
        rd(&mut m, tab),
        m.expr(Expr::Concat {
            items,
            ty: tt,
            span: span(),
        }),
    );
    m.assign(l, table);
    for (i, o) in (0..n).zip(outs) {
        let value = field(&mut m, tab, 8 * i, 8);
        let (c, next) = (not_of(&mut m, rst_n), rd(&mut m, d));
        let (t, f) = (nba(&mut m, o, value), nba(&mut m, o, next));
        let body = m.stmt_if(c, t, Some(f));
        let (ck, rn) = (rd(&mut m, clk), rd(&mut m, rst_n));
        m.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, ck), (Edge::Neg, rn)],
            body,
        );
    }
    m.done();
    b.finish(&[0])
}

#[test]
fn registers_that_read_one_constant_table_fold_it_once() {
    // The bits that the folds make do not grow with the readers times the table: the table is
    // folded once, and each reader folds its own byte.
    let n = 128u32;
    let ex = table_readers(n);
    let probes = craft_word::Probes::counting();
    let l = crate::lower::lower_counted(
        &ex,
        &crate::lower::eval::OPTS,
        None,
        &[],
        &|| Ok(()),
        probes.clone(),
    )
    .unwrap();
    let work = probes.fold_bits.get();
    assert!(work > 0, "the probe counted nothing");
    assert_clean(&l);
    let table = u64::from(8 * n);
    assert!(
        work <= 3 * table,
        "{work} bits folded for a table of {table} bits"
    );
    // Each register has its own byte.
    let regs = storage(&l, OpKind::Reg);
    assert_eq!(regs.len(), n as usize);
    let (out, _) = run_state(
        &l,
        &[("rst_n", 0)],
        &regs.iter().map(|r| (*r, 0)).collect::<Storage>(),
    );
    for i in 0..n {
        assert_eq!(out[&format!("o{i}")], u128::from(n - i), "o{i}");
    }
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

#[test]
fn async_reset_on_one_bit_struct_member_and_same_struct_clock() {
    // always_ff @(posedge hwif.clk or negedge hwif.rst_n) if (~hwif.rst_n) q <= 4'h9; else q <= d;
    let build = |negate: bool, rst_width: u32| -> Exchange {
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, false);
        let t4 = b.bits(4, false, false);
        let tr = b.bits(rst_width, false, false);
        let th = b.bits(8, false, false);
        let mut m = b.module("t");
        let hwif = m.input("hwif", th);
        let d = m.input("d", t4);
        let q = m.output("q", t4);
        let h0 = rd(&mut m, hwif);
        let clk = m.expr(Expr::Member {
            base: h0,
            lo: 0,
            width: 1,
            ty: t1,
            span: span(),
        });
        let h1 = rd(&mut m, hwif);
        let rst_ev = m.expr(Expr::Member {
            base: h1,
            lo: 3,
            width: rst_width,
            ty: tr,
            span: span(),
        });
        let h2 = rd(&mut m, hwif);
        let rst_use = m.expr(Expr::Member {
            base: h2,
            lo: 3,
            width: rst_width,
            ty: tr,
            span: span(),
        });
        let cond = if negate {
            m.unary(UnaryOp::Not, rst_use)
        } else {
            rst_use
        };
        let k9 = kw(&mut m, 4, "9");
        let r_stmt = nba(&mut m, q, k9);
        let rd_d = rd(&mut m, d);
        let n_stmt = nba(&mut m, q, rd_d);
        let body = m.stmt_if(cond, r_stmt, Some(n_stmt));
        m.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, clk), (Edge::Neg, rst_ev)],
            body,
        );
        m.done();
        b.finish(&[0])
    };
    let l = lowered(&build(true, 1));
    assert_clean(&l);
    assert!(text(&l).contains("rst async"), "{}", text(&l));
    let r = only_reg(&l);
    // bit 3 of hwif is rst_n: 0 resets to 9, 1 loads d.
    let (out0, _) = run_state(
        &l,
        &[("hwif", 0x00), ("d", 0x3)],
        &Storage::from([(r, 0x5)]),
    );
    assert_eq!(out0["q"], 0x9);
    let (out1, next1) = run_state(
        &l,
        &[("hwif", 0x08), ("d", 0x3)],
        &Storage::from([(r, 0x5)]),
    );
    assert_eq!(out1["q"], 0x5);
    assert_eq!(next1[&r], 0x3);
    // Polarity mismatch on struct member is still RTL0220.
    assert_eq!(one_error(&build(false, 1)).code(), RTL0220);
    // Multi-bit struct member as async reset is still RTL0220.
    assert_eq!(one_error(&build(true, 2)).code(), RTL0220);
}

#[test]
fn uniform_constant_input_port_propagates_to_async_reset() {
    // leaf: always_ff @(posedge clk or negedge rst_n) if (!rst_n) q <= boot; else q <= d;
    // top instantiates leaf with constant slice(s).
    let build = |boots: &[&str]| -> Exchange {
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, false);
        let t4 = b.bits(4, false, false);
        let mut leaf = b.module("leaf");
        let l_clk = leaf.input("clk", t1);
        let l_rst = leaf.input("rst_n", t1);
        let l_boot = leaf.input("boot", t4);
        let l_d = leaf.input("d", t4);
        let l_q = leaf.output("q", t4);
        let c = not_of(&mut leaf, l_rst);
        let rb = rd(&mut leaf, l_boot);
        let r = nba(&mut leaf, l_q, rb);
        let rd_d = rd(&mut leaf, l_d);
        let n = nba(&mut leaf, l_q, rd_d);
        let body = leaf.stmt_if(c, r, Some(n));
        let (ck, rn) = (rd(&mut leaf, l_clk), rd(&mut leaf, l_rst));
        leaf.proc_events(
            ProcKind::AlwaysFf,
            &[(Edge::Pos, ck), (Edge::Neg, rn)],
            body,
        );
        leaf.done();

        let mut top = b.module("top");
        let clk = top.input("clk", t1);
        let rst = top.input("rst_n", t1);
        let d = top.input("d", t4);
        for (idx, val) in boots.iter().enumerate() {
            let q = top.output(&format!("q{idx}"), t4);
            let b_const = kw(&mut top, 4, val);
            let b_slice = top.expr(Expr::Range {
                base: b_const,
                msb: 3,
                lsb: 0,
                left: 3,
                right: 0,
                elem: 1,
                ty: t4,
                span: span(),
            });
            let (c1, c2, c3, c4) = (
                rd(&mut top, clk),
                rd(&mut top, rst),
                rd(&mut top, d),
                rd(&mut top, q),
            );
            top.inst(
                &format!("u{idx}"),
                0,
                &[Some(c1), Some(c2), Some(b_slice), Some(c3), Some(c4)],
            );
        }
        top.done();
        b.finish(&[1])
    };
    // Single instance with constant 0xa folds cleanly.
    let l = lowered(&build(&["a"]));
    assert_clean(&l);
    assert!(text(&l).contains("rst async"), "{}", text(&l));
    // Two instances with the SAME constant 0xa also fold cleanly.
    let l2 = lowered(&build(&["a", "a"]));
    assert_clean(&l2);
    // Two instances with DIFFERENT constants fail with RTL0206.
    let errs = lower(&build(&["a", "b"]), &OPTS, None).unwrap_err();
    assert!(errs.iter().any(|d| d.code() == RTL0206), "{errs:#?}");
}

#[test]
fn dual_write_port_sync_unpacked_array_merges_plain_always_blocks() {
    // Two plain `always @(posedge clk)` blocks writing two ports of `reg [3:0] mem [0:3]`.
    let build = |kind: ProcKind, same_clk: bool| -> Exchange {
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, false);
        let t2 = b.bits(2, false, false);
        let t4 = b.bits(4, false, false);
        let tarr = b.array(t4, 0, 3);
        let mut m = b.module("t");
        let clk0 = m.input("clk0", t1);
        let clk1 = m.input("clk1", t1);
        let en0 = m.input("en0", t1);
        let en1 = m.input("en1", t1);
        let a0 = m.input("a0", t2);
        let a1 = m.input("a1", t2);
        let d0 = m.input("d0", t4);
        let d1 = m.input("d1", t4);
        let ra = m.input("ra", t2);
        let q = m.output("q", t4);
        let mem = m.var("mem", VarKind::Variable, tarr);
        // A bare name that nothing reads: the array is no memory, it is an array register.
        rd(&mut m, mem);
        let mk_write = |m: &mut ModBuilder<'_>, en: u32, addr: u32, data: u32| -> u32 {
            let b_mem = rd(m, mem);
            let idx = rd(m, addr);
            let lhs = m.expr(Expr::Index {
                base: b_mem,
                index: idx,
                left: 0,
                right: 3,
                elem: 4,
                ty: t4,
                span: span(),
            });
            let dv = rd(m, data);
            let w = m.stmt_assign(lhs, dv, true);
            let c = rd(m, en);
            m.stmt_if(c, w, None)
        };
        let b0 = mk_write(&mut m, en0, a0, d0);
        let ev0 = rd(&mut m, clk0);
        m.proc_events(kind, &[(Edge::Pos, ev0)], b0);
        let b1 = mk_write(&mut m, en1, a1, d1);
        let ev1 = rd(&mut m, if same_clk { clk0 } else { clk1 });
        m.proc_events(kind, &[(Edge::Pos, ev1)], b1);
        let r_mem = rd(&mut m, mem);
        let r_idx = rd(&mut m, ra);
        let read_elem = m.expr(Expr::Index {
            base: r_mem,
            index: r_idx,
            left: 0,
            right: 3,
            elem: 4,
            ty: t4,
            span: span(),
        });
        let lq = rd(&mut m, q);
        m.assign(lq, read_elem);
        m.done();
        b.finish(&[0])
    };
    let l = lowered(&build(ProcKind::Always, true));
    assert_clean(&l);
    let regs = storage(&l, OpKind::Reg);
    assert_eq!(regs.len(), 1);
    let init: Storage = regs.iter().map(|&r| (r, 0)).collect();
    // Write index 1 = 0x5 and index 2 = 0xa simultaneously in one cycle.
    let (_, next) = run_state(
        &l,
        &[
            ("en0", 1),
            ("a0", 1),
            ("d0", 0x5),
            ("en1", 1),
            ("a1", 2),
            ("d1", 0xa),
            ("ra", 0),
        ],
        &init,
    );
    assert_eq!(
        run_state(&l, &[("en0", 0), ("en1", 0), ("ra", 1)], &next).0["q"],
        0x5
    );
    assert_eq!(
        run_state(&l, &[("en0", 0), ("en1", 0), ("ra", 2)], &next).0["q"],
        0xa
    );
    // Collision on index 1: later block in source order (d1 = 0xc) wins.
    let (_, next_col) = run_state(
        &l,
        &[
            ("en0", 1),
            ("a0", 1),
            ("d0", 0x3),
            ("en1", 1),
            ("a1", 1),
            ("d1", 0xc),
            ("ra", 1),
        ],
        &next,
    );
    assert_eq!(
        run_state(&l, &[("en0", 0), ("en1", 0), ("ra", 1)], &next_col).0["q"],
        0xc
    );
    assert_eq!(
        run_state(&l, &[("en0", 0), ("en1", 0), ("ra", 2)], &next_col).0["q"],
        0xa
    );
    // Different clocks stay RTL0202.
    assert_eq!(one_error(&build(ProcKind::Always, false)).code(), RTL0202);
    // `always_ff` forbids multiple processes writing one variable (IEEE 1800-2023 9.2.2.4): RTL0202.
    assert_eq!(one_error(&build(ProcKind::AlwaysFf, true)).code(), RTL0202);
}
