//! Temporaries that several plain `always` procedures share (`lower::temp`).
//!
//! IEEE 1800-2023 9.2.2.2 (printed page 222) forbids a second writer for `always_comb`,
//! 9.2.2.2.2 (page 223) allows it for `always`, and 4.7 (page 69) lets a procedure run to
//! completion as one event. A variable that each writer assigns completely before it reads it
//! is no driver; every other shared variable is still `RTL0202`.

use super::*;

/// A module with 4-bit inputs `a`, `b`, a 1-bit input `c`, 4-bit outputs `y1`, `y2`, `y3` and
/// the 4-bit variables `t` and `k`. `f` adds the procedures, with the variables in this order.
fn shared(f: impl FnOnce(&mut ModBuilder<'_>, &[u32])) -> Exchange {
    shared_with(true, f)
}

/// `shared`, with `y3` driven to 0 by a continuous assignment when `drive_y3` is set.
fn shared_with(drive_y3: bool, f: impl FnOnce(&mut ModBuilder<'_>, &[u32])) -> Exchange {
    let mut b = ExBuilder::new();
    let (t4, t1) = (b.bits(4, false, false), b.bits(1, false, false));
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let bb = m.input("b", t4);
    let c = m.input("c", t1);
    let y1 = m.output("y1", t4);
    let y2 = m.output("y2", t4);
    let y3 = m.output("y3", t4);
    let t = m.var("t", VarKind::Variable, t4);
    let k = m.var("k", VarKind::Variable, t4);
    f(&mut m, &[a, bb, c, y1, y2, y3, t, k]);
    if drive_y3 {
        let (ly, zero) = (m.refv(y3), kw(&mut m, 4, "0"));
        m.assign(ly, zero);
    }
    m.done();
    b.finish(&[0])
}

const A: usize = 0;
const B: usize = 1;
const C: usize = 2;
const Y1: usize = 3;
const Y2: usize = 4;
const Y3: usize = 5;
const T: usize = 6;
const K: usize = 7;

/// `always @* body`.
fn plain(m: &mut ModBuilder<'_>, body: u32) {
    m.proc_with(ProcKind::Always, Timing::Implicit, body);
}

/// `t = src; y = t + 1;`: a read of `t` that follows its write.
fn use_temp(m: &mut ModBuilder<'_>, v: &[u32], src: usize, y: usize) -> u32 {
    use_var(m, v, T, src, y)
}

/// `var = src; y = var + 1;` for the variable `var` of `v`.
fn use_var(m: &mut ModBuilder<'_>, v: &[u32], var: usize, src: usize, y: usize) -> u32 {
    let rs = rd(m, v[src]);
    let w = asg(m, v[var], rs);
    let (rt, one) = (rd(m, v[var]), kw(m, 4, "1"));
    let sum = m.binary(BinOp::Add, rt, one);
    let r = asg(m, v[y], sum);
    m.stmt_block(&[w, r])
}

/// The error of a module whose procedures share `t` and are a real conflict.
fn conflict(ex: &Exchange) -> Diagnostic {
    let d = one_error(ex);
    assert_eq!(d.code(), RTL0202, "{d:#?}");
    assert!(
        d.message
            .starts_with("bits [3:0] of `t` have more than one driver: "),
        "{d:#?}"
    );
    d
}

#[test]
fn shared_temporary_of_two_always_blocks_is_no_conflict() {
    // always @* begin t = a; y1 = t + 1; end
    // always @* begin t = b; y2 = t + 1; end
    let ex = shared(|m, v| {
        let (p1, p2) = (use_temp(m, v, A, Y1), use_temp(m, v, B, Y2));
        plain(m, p1);
        plain(m, p2);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(
        text(&l),
        "sc.word 1\nmodule \"t\" {\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  \
         %2 = input \"c\" : i1\n  %3 = const 0x0 : i4\n  %4 = const 0x1 : i4\n  \
         %5 = add %0, %4 : i4\n  %6 = const 0x1 : i4\n  %7 = add %1, %6 : i4\n  \
         output \"y1\" %5\n  output \"y2\" %7\n  output \"y3\" %3\n}\n"
    );
    for (a, b) in [(0u128, 0u128), (3, 9), (15, 15), (7, 0)] {
        let o = run(&l, &[("a", a), ("b", b)]);
        assert_eq!((o["y1"], o["y2"]), ((a + 1) % 16, (b + 1) % 16));
    }
}

#[test]
fn shared_loop_counter_of_edge_triggered_always_blocks() {
    // always @(posedge c) for (t = 0; t < 3; t += 1) y <= y + src; in two blocks: the counter
    // is a temporary of each block and no register; `<=` reads the old `y` in every iteration.
    let ex = shared(|m, v| {
        for (src, y) in [(A, Y1), (B, Y2)] {
            let (zero, ri, three) = (kw(m, 4, "0"), rd(m, v[T]), kw(m, 4, "3"));
            let init = asg(m, v[T], zero);
            let cond = m.binary(BinOp::Lt, ri, three);
            let step = inc(m, v[T], 4);
            let (ry, rs) = (rd(m, v[y]), rd(m, v[src]));
            let sum = m.binary(BinOp::Add, ry, rs);
            let body = nba(m, v[y], sum);
            let lp = m.stmt(Stmt::For {
                init: vec![init],
                cond: Some(cond),
                step: vec![step],
                body,
                span: span(),
            });
            let clk = rd(m, v[C]);
            m.proc_events(ProcKind::Always, &[(Edge::Pos, clk)], lp);
        }
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(storage(&l, OpKind::Reg).len(), 2, "{}", text(&l));
    let ins = [("a", 5), ("b", 2), ("c", 1)];
    let (o, st) = run_state(&l, &ins, &Storage::new());
    assert_eq!((o["y1"], o["y2"]), (0, 0));
    let (o, _) = run_state(&l, &ins, &st);
    assert_eq!((o["y1"], o["y2"]), (5, 2));
}

#[test]
fn shared_variable_written_on_all_paths_by_if_else_is_no_conflict() {
    // always @* begin if (c) t = a; else t = b; y1 = t; end
    let ex = shared(|m, v| {
        let (rc, ra, rb) = (rd(m, v[C]), rd(m, v[A]), rd(m, v[B]));
        let (w1, w2) = (asg(m, v[T], ra), asg(m, v[T], rb));
        let iff = m.stmt_if(rc, w1, Some(w2));
        let rt = rd(m, v[T]);
        let r = asg(m, v[Y1], rt);
        let p1 = m.stmt_block(&[iff, r]);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p1);
        plain(m, p2);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for (a, b, c) in [(3u128, 9u128, 1u128), (3, 9, 0)] {
        let o = run(&l, &[("a", a), ("b", b), ("c", c)]);
        assert_eq!((o["y1"], o["y2"]), (if c == 1 { a } else { b }, b + 1));
    }
}

/// A function `f() = t` that reads the shared variable, and a result variable `f`.
fn reader_function(m: &mut ModBuilder<'_>, t: u32) -> u32 {
    let r = local_var(m, "f", 4);
    let rt = rd(m, t);
    let body = asg(m, r, rt);
    m.sub("f", Some(r), &[], body)
}

#[test]
fn function_that_reads_the_shared_variable_after_the_write_is_no_conflict() {
    // always @* begin t = a; y1 = f() + 1; end, with f() = t; and a second block like it.
    let ex = shared(|m, v| {
        let f = reader_function(m, v[T]);
        for (src, y) in [(A, Y1), (B, Y2)] {
            let rs = rd(m, v[src]);
            let w = asg(m, v[T], rs);
            let (c, one) = (call(m, f, &[], 4), kw(m, 4, "1"));
            let sum = m.binary(BinOp::Add, c, one);
            let r = asg(m, v[y], sum);
            let body = m.stmt_block(&[w, r]);
            plain(m, body);
        }
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    let o = run(&l, &[("a", 3), ("b", 9)]);
    assert_eq!((o["y1"], o["y2"]), (4, 10));
}

#[test]
fn function_that_reads_the_shared_variable_before_the_write_is_rtl0202() {
    // always @* begin y1 = f(); t = a; end: f() reads what the other block left.
    let ex = shared(|m, v| {
        let f = reader_function(m, v[T]);
        let c = call(m, f, &[], 4);
        let r = asg(m, v[Y1], c);
        let ra = rd(m, v[A]);
        let w = asg(m, v[T], ra);
        let p1 = m.stmt_block(&[r, w]);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p1);
        plain(m, p2);
    });
    conflict(&ex);
}

#[test]
fn shared_variable_read_before_it_is_written_is_rtl0202() {
    // always @* begin y1 = t; t = a; end
    let ex = shared(|m, v| {
        let (rt, ra) = (rd(m, v[T]), rd(m, v[A]));
        let (r, w) = (asg(m, v[Y1], rt), asg(m, v[T], ra));
        let p1 = m.stmt_block(&[r, w]);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p1);
        plain(m, p2);
    });
    let d = conflict(&ex);
    assert_eq!(
        d.message,
        "bits [3:0] of `t` have more than one driver: the `always` procedure at test.sv:0..0 \
         and the `always` procedure at test.sv:0..0"
    );
    assert_eq!(d.payload["drivers"], serde_json::json!(["comb", "comb"]));
}

#[test]
fn shared_variable_written_on_some_paths_only_is_rtl0202() {
    // always @* begin if (c) t = a; y1 = t; end
    let ex = shared(|m, v| {
        let (rc, ra) = (rd(m, v[C]), rd(m, v[A]));
        let w = asg(m, v[T], ra);
        let iff = m.stmt_if(rc, w, None);
        let rt = rd(m, v[T]);
        let r = asg(m, v[Y1], rt);
        let p1 = m.stmt_block(&[iff, r]);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p1);
        plain(m, p2);
    });
    conflict(&ex);
}

#[test]
fn shared_variable_written_after_the_loop_body_only_is_rtl0202() {
    // always @* begin for (y3 = 0; y3 < 1; y3 += 1) t = a; y1 = t; end: the body may not run.
    let ex = shared_with(false, |m, v| {
        let ra = rd(m, v[A]);
        let w = asg(m, v[T], ra);
        let lp = for_loop(m, v[Y3], 4, "1", w);
        let rt = rd(m, v[T]);
        let r = asg(m, v[Y1], rt);
        let p1 = m.stmt_block(&[lp, r]);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p1);
        plain(m, p2);
    });
    conflict(&ex);
}

#[test]
fn shared_variable_with_a_nonblocking_write_is_rtl0202() {
    // always @* begin t <= a; y1 = t; end
    let ex = shared(|m, v| {
        let ra = rd(m, v[A]);
        let w = nba(m, v[T], ra);
        let rt = rd(m, v[T]);
        let r = asg(m, v[Y1], rt);
        let p1 = m.stmt_block(&[w, r]);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p1);
        plain(m, p2);
    });
    conflict(&ex);
}

#[test]
fn shared_variable_written_in_part_is_rtl0202() {
    // always @* begin t[1:0] = a[1:0]; y1 = t; end: the rest of `t` is not written.
    let ex = shared(|m, v| {
        let (lo, ra) = (part(m, v[T], 4, 1, 0), part(m, v[A], 4, 1, 0));
        let w = m.stmt_assign(lo, ra, false);
        let rt = rd(m, v[T]);
        let r = asg(m, v[Y1], rt);
        let p1 = m.stmt_block(&[w, r]);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p1);
        plain(m, p2);
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0202, "{d:#?}");
    assert!(
        d.message
            .starts_with("bits [1:0] of `t` have more than one driver: "),
        "{d:#?}"
    );
}

#[test]
fn shared_variable_read_by_a_continuous_assignment_is_rtl0202() {
    // assign y3 = t; and two blocks that write t.
    let ex = shared_with(false, |m, v| {
        let (p1, p2) = (use_temp(m, v, A, Y1), use_temp(m, v, B, Y2));
        plain(m, p1);
        plain(m, p2);
        let (ly, rt) = (rd(m, v[Y3]), rd(m, v[T]));
        m.assign(ly, rt);
    });
    conflict(&ex);
}

#[test]
fn shared_variable_read_by_a_third_procedure_is_rtl0202() {
    // always @* y3 = t; reads what the two blocks write.
    let ex = shared_with(false, |m, v| {
        let (p1, p2) = (use_temp(m, v, A, Y1), use_temp(m, v, B, Y2));
        plain(m, p1);
        plain(m, p2);
        let rt = rd(m, v[T]);
        let p3 = asg(m, v[Y3], rt);
        plain(m, p3);
    });
    conflict(&ex);
}

#[test]
fn shared_variable_named_in_an_event_list_is_rtl0202() {
    // always @(t) begin t = b; y2 = t + 1; end next to a block that writes t.
    let ex = shared(|m, v| {
        let p1 = use_temp(m, v, A, Y1);
        plain(m, p1);
        let p2 = use_temp(m, v, B, Y2);
        let et = rd(m, v[T]);
        m.proc_events(ProcKind::Always, &[(Edge::Any, et)], p2);
    });
    conflict(&ex);
}

#[test]
fn shared_output_port_is_rtl0202() {
    // The temporary is the output port y1: the port reads it.
    let ex = shared(|m, v| {
        let ra = rd(m, v[A]);
        let w1 = asg(m, v[Y1], ra);
        let rb = rd(m, v[B]);
        let w2 = asg(m, v[Y1], rb);
        plain(m, w1);
        plain(m, w2);
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0202, "{d:#?}");
    assert!(
        d.message
            .starts_with("bits [3:0] of `y1` have more than one driver")
    );
}

#[test]
fn shared_variable_of_always_comb_blocks_is_rtl0202() {
    // IEEE 1800-2023 9.2.2.2: the same shape in two always_comb is illegal.
    let ex = shared(|m, v| {
        let (p1, p2) = (use_temp(m, v, A, Y1), use_temp(m, v, B, Y2));
        m.proc_comb(p1);
        m.proc_comb(p2);
    });
    let d = conflict(&ex);
    assert_eq!(d.payload["drivers"], serde_json::json!(["comb", "comb"]));
}

#[test]
fn shared_variable_of_always_comb_and_always_is_rtl0202() {
    let ex = shared(|m, v| {
        let (p1, p2) = (use_temp(m, v, A, Y1), use_temp(m, v, B, Y2));
        m.proc_comb(p1);
        plain(m, p2);
    });
    conflict(&ex);
}

#[test]
fn shared_variable_of_always_ff_blocks_is_rtl0202() {
    let ex = shared(|m, v| {
        let (p1, p2) = (use_temp(m, v, A, Y1), use_temp(m, v, B, Y2));
        let (c1, c2) = (rd(m, v[C]), rd(m, v[C]));
        m.proc_ff(Edge::Pos, c1, p1);
        m.proc_ff(Edge::Pos, c2, p2);
    });
    let d = conflict(&ex);
    assert_eq!(d.payload["drivers"], serde_json::json!(["ff", "ff"]));
}

/// Asserts that the errors of a failing lowering include the conflict on `t`.
fn assert_conflict_on_t(ex: &Exchange) {
    let d = errors(ex);
    assert!(
        d.iter().any(|d| d.code() == RTL0202
            && d.message
                .starts_with("bits [3:0] of `t` have more than one driver: ")),
        "{d:#?}"
    );
}

mod flow;
