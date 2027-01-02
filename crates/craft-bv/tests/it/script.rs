//! The reader.

use std::fmt::Write;

use craft_bv::eval::eval;
use craft_bv::parse::parse;
use craft_bv::{Answer, Bv, solve};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};

fn holds(term: &str) -> bool {
    let s = parse(&format!("(set-logic QF_BV)(assert {term})(check-sat)")).unwrap();
    eval(&s.arena, &s.assertions, &[])[0].is_one()
}

/// Facts of the SMT-LIB theory of bit-vectors, each also confirmed by the reference solvers in
/// `bench fuzz`.
#[test]
fn operators_have_their_smt_lib_meaning() {
    for t in [
        "(= (bvudiv #x7 #x0) #xf)",
        "(= (bvurem #x7 #x0) #x7)",
        "(= (bvsdiv #x9 #x0) #x1)",
        "(= (bvsdiv #x7 #x0) #xf)",
        "(= (bvsrem #x9 #x0) #x9)",
        "(= (bvsmod #x9 #x0) #x9)",
        "(= (bvsdiv #x8 #xf) #x8)",
        "(= (bvsmod #x9 #x2) #x1)",
        "(= (bvsrem #x9 #x2) #xf)",
        "(= (bvsmod #x7 #xe) #xf)",
        "(= (bvshl #x1 #x4) #x0)",
        "(= (bvashr #x8 #x9) #xf)",
        "(= ((_ rotate_left 1) #b1000) #b0001)",
        "(= ((_ rotate_right 1) #b0001) #b1000)",
        "(= ((_ sign_extend 4) #x8) #xf8)",
        "(= ((_ zero_extend 4) #x8) #x08)",
        "(= ((_ extract 2 1) #b0100) #b10)",
        "(= ((_ repeat 2) #b10) #b1010)",
        "(= (concat #b1 #b0) #b10)",
        "(= (bvcomp #x1 #x1) #b1)",
        "(bvslt #x8 #x7)",
        "(bvult #x7 #x8)",
        "(bvumulo #x4 #x4)",
        "(bvsmulo #x4 #x2)",
        "(not (bvsmulo #xc #x2))",
        "(bvuaddo #xf #x1)",
        "(bvsaddo #x7 #x1)",
        "(bvusubo #x0 #x1)",
        "(bvssubo #x8 #x1)",
        "(bvnego #x8)",
        "(bvsdivo #x8 #xf)",
        "(=> false true false true)",
        "(distinct #x1 #x2 #x3)",
        "(let ((x #x1)) (let ((x #x2) (y x)) (and (= x #x2) (= y #x1))))",
        "(= (_ bv18446744073709551617 65) (concat #b1 #x0000000000000001))",
    ] {
        assert!(holds(t), "{t}");
    }
}

#[test]
fn a_defined_function_is_expanded() {
    let t = "(define-fun f ((x (_ BitVec 4)) (y (_ BitVec 4))) (_ BitVec 4) (bvsub x y))\
             (assert (= (f #x1 #x2) #xf))(check-sat)";
    let s = parse(t).unwrap();
    assert!(eval(&s.arena, &s.assertions, &[])[0].is_one());
}

/// The body of a defined function sees its parameters and the names before it, and nothing that
/// is bound where it is called.
#[test]
fn a_defined_function_does_not_see_the_bindings_of_its_caller() {
    for t in [
        // A `let` of the caller with the name of a variable of the body.
        "(define-const y (_ BitVec 4) #x5)\
         (define-fun f ((x (_ BitVec 4))) (_ BitVec 4) (bvadd x y))\
         (assert (let ((y #x1)) (= (f y) #x6)))",
        // A parameter of the calling function with that name.
        "(define-const x (_ BitVec 4) #x5)\
         (define-fun g ((a (_ BitVec 4))) (_ BitVec 4) (bvadd a x))\
         (define-fun f ((x (_ BitVec 4))) (_ BitVec 4) (g x))\
         (assert (= (f #x1) #x6))",
        // The binding is back after the call, and the parameter is gone.
        "(define-const a (_ BitVec 4) #x9)\
         (define-fun f ((a (_ BitVec 4))) (_ BitVec 4) (bvadd a a))\
         (assert (let ((y #x1)) (= (bvadd (f #x2) y a) #xe)))",
    ] {
        let s = parse(t).unwrap();
        assert!(eval(&s.arena, &s.assertions, &[])[0].is_one(), "{t}");
    }
}

/// Each function calls the one before it twice with the same argument, and a long chain of
/// functions calls through to the first.
#[test]
fn calls_of_defined_functions_are_read_once_and_without_recursion() {
    let p = "((a (_ BitVec 8))) (_ BitVec 8)";
    let mut t = format!("(define-fun f0 {p} a)");
    for i in 1..=60 {
        write!(t, "(define-fun f{i} {p} (bvadd (f{} a) (f{0} a)))", i - 1).unwrap();
    }
    for i in 61..=30_000 {
        write!(t, "(define-fun f{i} {p} (bvadd #x01 (f{} a)))", i - 1).unwrap();
    }
    // 2^60 a + 29940.
    t += "(assert (= (f30000 #x07) #xf4))";
    let s = parse(&t).unwrap();
    assert!(eval(&s.arena, &s.assertions, &[])[0].is_one());
}

/// A quoted symbol is a name and never a literal, and a literal is never a name.
#[test]
fn a_quoted_symbol_is_not_a_literal() {
    let s = parse("(declare-const |#b1| (_ BitVec 1))(assert (= #b1 |#b1|))").unwrap();
    for b in [false, true] {
        let v = eval(&s.arena, &s.assertions, &[Bv::bit1(b)]);
        assert_eq!(v, [Bv::bit1(b)]);
    }
    assert_eq!(s.arena.vars(), [("#b1".to_owned(), 1)]);
}

#[test]
fn what_is_not_supported_is_named() {
    // 2^33 bits and a few: the sum of the widths does not fit 32 bits.
    let mut wide = "(declare-const x (_ BitVec 8))(assert ".to_owned();
    for i in 0..30 {
        let p = if i == 0 {
            "x".to_owned()
        } else {
            format!("a{}", i - 1)
        };
        write!(wide, "(let ((a{i} (concat {p} {p}))) ").unwrap();
    }
    write!(wide, "(= (concat a29 x) x){})", ")".repeat(30)).unwrap();
    let f = "(define-fun f ((x Bool)) Bool";
    for (t, what) in [
        (wide.as_str(), "width 2097152 is not supported"),
        (
            "(declare-const x Bool)(declare-fun x () Bool)",
            "`x` is declared twice",
        ),
        (
            "(declare-const x Bool)(define-fun x ((y Bool)) Bool y)",
            "`x` is declared twice",
        ),
        (
            "(define-fun x ((y Bool)) Bool y)(define-const x Bool true)",
            "`x` is declared twice",
        ),
        (
            "(define-const x Bool true)(declare-const |x| Bool)",
            "`x` is declared twice",
        ),
        (
            "(define-fun P ((x Bool) (x Bool)) Bool x)",
            "`x` is bound twice",
        ),
        (
            "(assert (let ((x true) (x false)) x))",
            "`x` is bound twice",
        ),
        ("(assert (let ((#b1 #b0)) true))", "a binding is expected"),
        ("(declare-const #b1 (_ BitVec 1))", "a symbol is expected"),
        ("(declare-const true Bool)", "`true` cannot be declared"),
        ("(assert (= #b1_0 #b110))", "`#b1_0` is not declared"),
        ("(assert (= (_ bv+2 3) #b010))", "a constant is expected"),
        ("(assert (= (_ bv2 +3) #b010))", "a number is expected"),
        // A function sees neither itself nor what comes after it.
        (
            &format!("{f} (f x))(assert (f true))"),
            "`f` is not supported with these operands",
        ),
        (
            &format!("{f} y)(declare-const y Bool)(assert (f true))"),
            "`y` is not declared",
        ),
        ("(push 1)", "command `push` is not supported"),
        ("(set-logic QF_ABV)", "logic QF_ABV is not supported"),
        ("(assert x)", "`x` is not declared"),
        ("(assert #b1)", "term has another sort"),
        (
            "(assert (= #b1 #b11))",
            "`=` is not supported with these operands",
        ),
        (
            "(assert (bvfoo #b1 #b1))",
            "`bvfoo` is not supported with these operands",
        ),
        (
            "(assert ((_ extract 4 0) #xf))",
            "`(_ extract ...)` is not supported with these operands",
        ),
        ("(declare-const x (_ BitVec 0))", "sort is not supported"),
        (
            "(declare-const x (_ BitVec 99999999))",
            "sort is not supported",
        ),
        ("(assert true", "`(` is not closed"),
        (")", "`)` without `(`"),
        ("()", "command `` is not supported"),
        ("(assert ())", "a term is expected"),
        ("(assert (let ((x)) x))", "a binding is expected"),
        ("(assert (_ bv1 0))", "a constant is expected"),
    ] {
        assert_eq!(parse(t).err().map(|e| e.what), Some(what.to_owned()), "{t}");
    }
}

/// The answer of the whole procedure with the in-process engine.
fn answer(text: &str) -> Answer {
    let s = parse(text).unwrap();
    solve(
        &s.arena,
        &s.assertions,
        &mut BatSolver::new(),
        Budget::UNLIMITED,
        &Job::default(),
    )
    .unwrap()
    .answer
}

/// `v` and `u` are defined with the shared term `(bvurem u w)`. The walk from `v` comes to that
/// term before `u`, so the cycle of `u` closes at the term and not at the variable.
#[test]
fn a_cycle_that_closes_at_a_shared_term_is_found() {
    let t = "(declare-const v (_ BitVec 4))(declare-const u (_ BitVec 4))\
             (declare-const w (_ BitVec 4))\
             (assert (= v (bvudiv (bvurem u w) #x3)))\
             (assert (= u (bvnot (bvlshr (bvurem u w) #x1))))\
             (assert (bvult #x2 w))(check-sat)";
    assert!(matches!(answer(t), Answer::Sat(_)));
}
