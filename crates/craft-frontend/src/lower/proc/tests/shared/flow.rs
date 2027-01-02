//! The paths of the analysis of shared temporaries: `continue`, `case`, selects, calls, the
//! users outside the procedures, and the limits (`lower::temp`).

use super::*;
use crate::codes::RTL0251;
use crate::exchange::model::PartDir;

/// `var = rhs` as an expression (the step of a `for`).
fn assign_expr(m: &mut ModBuilder<'_>, var: u32, rhs: u32) -> u32 {
    let lhs = m.refv(var);
    let ty = m.ty_of(lhs);
    m.expr(Expr::Assign {
        lhs,
        rhs,
        nonblocking: false,
        op: None,
        ty,
        span: span(),
    })
}

/// `if (c) continue; t = a;`
fn skip_then_write(m: &mut ModBuilder<'_>, v: &[u32]) -> u32 {
    let rc = rd(m, v[C]);
    let cont = m.stmt(Stmt::Continue { span: span() });
    let skip = m.stmt_if(rc, cont, None);
    let ra = rd(m, v[A]);
    let w = asg(m, v[T], ra);
    m.stmt_block(&[skip, w])
}

#[test]
fn for_step_that_reads_after_a_continue_is_rtl0202() {
    // for (y3 = 0; y3 < 1; y3 += 1, y1 = t) begin if (c) continue; t = a; end
    // `continue` skips `t = a`, and the step runs next.
    let ex = shared_with(false, |m, v| {
        let zero = kw(m, 4, "0");
        let init = asg(m, v[Y3], zero);
        let (ri, one) = (rd(m, v[Y3]), kw(m, 4, "1"));
        let cond = m.binary(BinOp::Lt, ri, one);
        let st1 = inc(m, v[Y3], 4);
        let rt = rd(m, v[T]);
        let st2 = assign_expr(m, v[Y1], rt);
        let body = skip_then_write(m, v);
        let lp = m.stmt(Stmt::For {
            init: vec![init],
            cond: Some(cond),
            step: vec![st1, st2],
            body,
            span: span(),
        });
        plain(m, lp);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    });
    conflict(&ex);
}

#[test]
fn do_while_condition_that_reads_after_a_continue_is_rtl0202() {
    // do begin if (c) continue; t = a; end while (t < 1);
    let ex = shared(|m, v| {
        let body = skip_then_write(m, v);
        let (rt, one) = (rd(m, v[T]), kw(m, 4, "1"));
        let cond = m.binary(BinOp::Lt, rt, one);
        let lp = m.stmt(Stmt::DoWhile {
            body,
            cond,
            span: span(),
        });
        plain(m, lp);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    });
    assert_conflict_on_t(&ex);
}

#[test]
fn for_step_that_reads_after_the_write_is_no_conflict() {
    // for (y3 = 0; y3 < 1; y3 += 1, y1 = t) t = a;
    let ex = shared_with(false, |m, v| {
        let zero = kw(m, 4, "0");
        let init = asg(m, v[Y3], zero);
        let (ri, one) = (rd(m, v[Y3]), kw(m, 4, "1"));
        let cond = m.binary(BinOp::Lt, ri, one);
        let st1 = inc(m, v[Y3], 4);
        let rt = rd(m, v[T]);
        let st2 = assign_expr(m, v[Y1], rt);
        let ra = rd(m, v[A]);
        let body = asg(m, v[T], ra);
        let lp = m.stmt(Stmt::For {
            init: vec![init],
            cond: Some(cond),
            step: vec![st1, st2],
            body,
            span: span(),
        });
        plain(m, lp);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_eq!(run(&l, &[("a", 3), ("b", 9)])["y1"], 3);
}

/// `case (c) 0: t = a; 1: t = b; [default: t = b;] endcase y1 = t;` and a second writer.
fn case_module(with_default: bool) -> Exchange {
    shared(|m, v| {
        let (ra, rb, rc) = (rd(m, v[A]), rd(m, v[B]), rd(m, v[C]));
        let (w0, w1) = (asg(m, v[T], ra), asg(m, v[T], rb));
        let (k0, k1) = (kw(m, 1, "0"), kw(m, 1, "1"));
        let cs = if with_default {
            stmt_case(m, CaseKind::Case, Check::None, rc, &[(&[k0], w0)], Some(w1))
        } else {
            stmt_case(
                m,
                CaseKind::Case,
                Check::None,
                rc,
                &[(&[k0], w0), (&[k1], w1)],
                None,
            )
        };
        let rt = rd(m, v[T]);
        let r = asg(m, v[Y1], rt);
        let p1 = m.stmt_block(&[cs, r]);
        plain(m, p1);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    })
}

#[test]
fn case_without_default_is_not_a_write_on_every_path() {
    conflict(&case_module(false));
}

#[test]
fn case_with_default_is_a_write_on_every_path() {
    let l = lowered(&case_module(true));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for (c, want) in [(0u128, 3u128), (1, 9)] {
        assert_eq!(run(&l, &[("a", 3), ("b", 9), ("c", c)])["y1"], want);
    }
}

#[test]
fn computed_index_write_is_not_a_whole_write() {
    // t[c] = 1; y1 = t;
    let ex = shared(|m, v| {
        let rc = rd(m, v[C]);
        let lhs = bit_at(m, v[T], 4, rc);
        let one = kw(m, 1, "1");
        let w = m.stmt_assign(lhs, one, false);
        let rt = rd(m, v[T]);
        let r = asg(m, v[Y1], rt);
        let p1 = m.stmt_block(&[w, r]);
        plain(m, p1);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0202, "{d:#?}");
    assert!(d.message.contains("of `t` have more than one driver"));
}

#[test]
fn computed_part_write_is_not_a_whole_write() {
    // t[c +: 2] = a[1:0]; y1 = t;
    let ex = shared(|m, v| {
        let rc = rd(m, v[C]);
        let base = m.refv(v[T]);
        let ty = m.bits(2, false, false);
        let lhs = m.expr(Expr::Part {
            base,
            start: rc,
            width: 2,
            dir: PartDir::Up,
            left: 3,
            right: 0,
            elem: 1,
            ty,
            span: span(),
        });
        let ra = part(m, v[A], 4, 1, 0);
        let w = m.stmt_assign(lhs, ra, false);
        let rt = rd(m, v[T]);
        let r = asg(m, v[Y1], rt);
        let p1 = m.stmt_block(&[w, r]);
        plain(m, p1);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    });
    let d = one_error(&ex);
    assert_eq!(d.code(), RTL0202, "{d:#?}");
}

#[test]
fn index_inside_a_target_is_a_read() {
    // y1 = 0; y1[t] = c; t = a;  reads t as the index before it is written.
    let ex = shared(|m, v| {
        let z = kw(m, 4, "0");
        let s0 = asg(m, v[Y1], z);
        let rt = rd(m, v[T]);
        let lhs = bit_at(m, v[Y1], 4, rt);
        let rc = rd(m, v[C]);
        let w = m.stmt_assign(lhs, rc, false);
        let ra = rd(m, v[A]);
        let s2 = asg(m, v[T], ra);
        let p1 = m.stmt_block(&[s0, w, s2]);
        plain(m, p1);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    });
    conflict(&ex);
}

#[test]
fn task_that_writes_the_variable_keeps_the_drivers() {
    // task set; t = a; endtask  always @* begin set(); y1 = t; end
    // The write inside the task does not count for the statements that follow the call.
    let ex = shared(|m, v| {
        let ra = rd(m, v[A]);
        let body = asg(m, v[T], ra);
        let task = m.sub("set", None, &[], body);
        let c = call(m, task, &[], 1);
        let sc = stmt_expr(m, c);
        let rt = rd(m, v[T]);
        let r = asg(m, v[Y1], rt);
        let p1 = m.stmt_block(&[sc, r]);
        plain(m, p1);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    });
    conflict(&ex);
}

// ----- users outside the procedures, through a function -----

#[test]
fn function_in_a_continuous_assignment_reads_the_variable() {
    // function f() = t; assign y3 = f(); and two blocks that write t.
    let ex = shared_with(false, |m, v| {
        let f = reader_function(m, v[T]);
        let (p1, p2) = (use_temp(m, v, A, Y1), use_temp(m, v, B, Y2));
        plain(m, p1);
        plain(m, p2);
        let c = call(m, f, &[], 4);
        let ly = rd(m, v[Y3]);
        m.assign(ly, c);
    });
    conflict(&ex);
}

#[test]
fn function_in_an_initial_value_reads_the_variable() {
    // logic [3:0] y3 = f();
    let ex = shared_with(false, |m, v| {
        let f = reader_function(m, v[T]);
        let (p1, p2) = (use_temp(m, v, A, Y1), use_temp(m, v, B, Y2));
        plain(m, p1);
        plain(m, p2);
        let c = call(m, f, &[], 4);
        m.set_init(v[Y3], c);
    });
    conflict(&ex);
}

#[test]
fn function_in_an_instance_connection_reads_the_variable() {
    // leaf u (.x(f()), .o(y3)); with f() = t, and two blocks that write t.
    let mut b = ExBuilder::new();
    let (t4, t1) = (b.bits(4, false, false), b.bits(1, false, false));
    let mut leaf = b.module("leaf");
    let (x, o) = (leaf.input("x", t4), leaf.output("o", t4));
    let (lo, rx) = (leaf.refv(o), leaf.refv(x));
    leaf.assign(lo, rx);
    let leaf = leaf.done();
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let bb = m.input("b", t4);
    let c = m.input("c", t1);
    let (y1, y2, y3) = (m.output("y1", t4), m.output("y2", t4), m.output("y3", t4));
    let t = m.var("t", VarKind::Variable, t4);
    let v = [a, bb, c, y1, y2, y3, t];
    let f = reader_function(&mut m, t);
    let (p1, p2) = (use_temp(&mut m, &v, A, Y1), use_temp(&mut m, &v, B, Y2));
    plain(&mut m, p1);
    plain(&mut m, p2);
    let (cf, ry) = (call(&mut m, f, &[], 4), m.refv(y3));
    m.inst("u", leaf, &[Some(cf), Some(ry)]);
    m.done();
    conflict(&b.finish(&[1]));
}

// ----- ignored statements -----

#[test]
fn ignored_statement_does_not_stop_the_analysis() {
    // always @* begin $display; t = a; y1 = t + 1; end next to a block that writes t.
    let mut b = ExBuilder::new();
    let (t4, t1) = (b.bits(4, false, false), b.bits(1, false, false));
    let use_ = b.construct("system", "$display", span());
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let bb = m.input("b", t4);
    let c = m.input("c", t1);
    let (y1, y2, y3) = (m.output("y1", t4), m.output("y2", t4), m.output("y3", t4));
    let t = m.var("t", VarKind::Variable, t4);
    let v = [a, bb, c, y1, y2, y3, t];
    let shown = m.stmt(Stmt::Unsupported { use_, span: span() });
    let body = use_temp(&mut m, &v, A, Y1);
    let p1 = m.stmt_block(&[shown, body]);
    plain(&mut m, p1);
    let p2 = use_temp(&mut m, &v, B, Y2);
    plain(&mut m, p2);
    let (ly, z) = (m.refv(y3), kw(&mut m, 4, "0"));
    m.assign(ly, z);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert!(of(&l.diags, &RTL0202).is_empty(), "{:#?}", l.diags);
    assert_eq!(of(&l.diags, &RTL0301).len(), 1, "{:#?}", l.diags);
    assert_eq!(of(&l.diags, &RTL0251).len(), 0);
    assert_eq!(run(&l, &[("a", 3), ("b", 9)])["y1"], 4);
}

// ----- limits -----

/// `f0() = t`, `f_k() = f_(k-1)() + f_(k-1)()`; the first block calls the last one after its
/// write of `t`. The calls double with every level.
fn doubling_chain(levels: u32) -> Exchange {
    shared(|m, v| {
        let mut last = reader_function(m, v[T]);
        for k in 1..=levels {
            let r = local_var(m, "f", 4);
            let (c1, c2) = (call(m, last, &[], 4), call(m, last, &[], 4));
            let sum = m.binary(BinOp::Add, c1, c2);
            let body = asg(m, r, sum);
            last = m.sub(&format!("f{k}"), Some(r), &[], body);
        }
        let ra = rd(m, v[A]);
        let w = asg(m, v[T], ra);
        let c = call(m, last, &[], 4);
        let r = asg(m, v[Y1], c);
        let p1 = m.stmt_block(&[w, r]);
        plain(m, p1);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    })
}

/// The notes `RTL0251` of a failing lowering, and whether `RTL0202` is among the errors.
fn stopped(ex: &Exchange) -> (Vec<Diagnostic>, bool) {
    let d = errors(ex);
    let notes = d.iter().filter(|d| d.code() == RTL0251).cloned().collect();
    (notes, d.iter().any(|d| d.code() == RTL0202))
}

#[test]
fn walk_that_needs_too_many_steps_keeps_the_drivers_with_a_note() {
    let (notes, conflict) = stopped(&doubling_chain(23));
    assert_eq!(notes.len(), 1, "{notes:#?}");
    assert_eq!(notes[0].severity(), Severity::Note);
    assert_eq!(notes[0].payload["variable"], "t");
    assert_eq!(notes[0].payload["reason"], "budget");
    assert!(
        notes[0].message.starts_with(
            "`t` is written by several plain `always` procedures and keeps its drivers"
        ),
        "{}",
        notes[0].message
    );
    assert!(conflict);
}

#[test]
fn walk_below_the_limit_is_a_temporary() {
    // Fourteen levels are 2^14 calls, well below the limit and below the unroll limit.
    let l = lowered(&doubling_chain(14));
    assert_eq!(l.diags, Vec::new());
    assert_eq!(run(&l, &[("a", 1), ("b", 2)])["y1"], 0);
}

#[test]
fn recursive_function_keeps_the_drivers_with_a_note() {
    // function f(); f = f(); endfunction  always @* begin t = a; y1 = f() + t; end
    let ex = shared(|m, v| {
        let r = local_var(m, "f", 4);
        let inner = call(m, 0, &[], 4);
        let rt = rd(m, v[T]);
        let sum = m.binary(BinOp::Add, inner, rt);
        let body = asg(m, r, sum);
        let f = m.sub("f", Some(r), &[], body);
        assert_eq!(f, 0);
        let ra = rd(m, v[A]);
        let w = asg(m, v[T], ra);
        let c = call(m, f, &[], 4);
        let s = asg(m, v[Y1], c);
        let p1 = m.stmt_block(&[w, s]);
        plain(m, p1);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    });
    let (notes, conflict) = stopped(&ex);
    assert_eq!(notes.len(), 1, "{notes:#?}");
    assert_eq!(notes[0].payload["reason"], "recursion");
    assert!(conflict);
}

#[test]
fn stop_in_a_procedure_leaves_the_variables_it_does_not_name() {
    // The first block of `t` calls a recursive function, so `t` keeps its drivers. The blocks
    // of `k` do not name `t`: `k` stays a temporary.
    let ex = shared_with(false, |m, v| {
        let r = local_var(m, "f", 4);
        let inner = call(m, 0, &[], 4);
        let body = asg(m, r, inner);
        let f = m.sub("f", Some(r), &[], body);
        let ra = rd(m, v[A]);
        let w = asg(m, v[T], ra);
        let c = call(m, f, &[], 4);
        let s = asg(m, v[Y1], c);
        let p1 = m.stmt_block(&[w, s]);
        plain(m, p1);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
        let pa = use_var(m, v, K, A, Y3);
        plain(m, pa);
        let rb = rd(m, v[B]);
        let pb = asg(m, v[K], rb);
        plain(m, pb);
    });
    let d = errors(&ex);
    let errs: Vec<&Diagnostic> = d.iter().filter(|d| d.code() == RTL0202).collect();
    assert_eq!(errs.len(), 1, "{d:#?}");
    assert!(errs[0].message.contains("of `t` have more than one driver"));
    let notes = of(&d, &RTL0251);
    assert_eq!(notes.len(), 1, "{d:#?}");
    assert_eq!(notes[0].payload["variable"], "t");
}

#[test]
fn very_deep_nesting_does_not_use_the_call_stack() {
    // The statements nest 20000 deep; a 256 KiB stack cannot hold a recursion of that depth.
    let ex = shared(|m, v| {
        let mut s = use_temp(m, v, A, Y1);
        for _ in 0..20_000 {
            s = m.stmt_block(&[s]);
        }
        plain(m, s);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    });
    let h = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let l = lowered(&ex);
            let o = run(&l, &[("a", 3), ("b", 9)]);
            drop(ex);
            (l.diags, o["y1"], o["y2"])
        })
        .unwrap();
    let (diags, y1, y2) = h.join().unwrap();
    assert_eq!(diags, Vec::new());
    assert_eq!((y1, y2), (4, 10));
}

#[test]
fn very_deep_case_nesting_does_not_use_the_call_stack() {
    let ex = shared(|m, v| {
        let mut s = use_temp(m, v, A, Y1);
        for _ in 0..3000 {
            let rc = rd(m, v[C]);
            let k0 = kw(m, 1, "0");
            let e = m.stmt(Stmt::Empty { span: span() });
            s = stmt_case(m, CaseKind::Case, Check::None, rc, &[(&[k0], e)], Some(s));
        }
        plain(m, s);
        let p2 = use_temp(m, v, B, Y2);
        plain(m, p2);
    });
    let h = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let r = lower(&ex, &OPTS, None);
            drop(ex);
            r.map(|l| {
                l.diags
                    .iter()
                    .map(|d| d.message.clone())
                    .collect::<Vec<_>>()
            })
            .map_err(|d| d.len())
        })
        .unwrap();
    // The inner `use_temp` runs only when `c` is not 0; the other paths leave `t` unwritten,
    // and nothing reads it there, so the temporary holds.
    let r = h.join().unwrap();
    // Only the latch of `y1`, which the outer cases leave unwritten, is reported.
    assert_eq!(
        r,
        Ok(vec!["this combinational procedure does not assign bits [3:0] of `y1` on every path, so they become a latch".to_owned()])
    );
}
